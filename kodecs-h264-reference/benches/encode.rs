//! Each encoder `kodecs_h264_reference::lineup` compares on each 1080p raw source, through
//! `just bench -- -p kodecs-h264-reference --features encode-bench --bench encode` after `just
//! fetch` has downloaded the raw sources once (`just bench` fetches only Nightly's): live, x264
//! and OpenH264 on one thread, and on every core the host has, x264 with sliced threads
//! (`zerolatency`'s default, rows of their own since they trade compression for latency), with
//! threads by frame at `veryfast`, and OpenH264 with a slice a thread, on up to the four threads
//! it supports; the live stream's pictures at a fixed QP, each encoder `lineup::Mode::LiveQp`
//! compares, kodecs-h264 among them, on one thread (rows named `<codec>-qp`); and every picture
//! intra, each encoder `lineup::Mode::Intra` compares, on one thread (rows named
//! `<codec>-intra`). Compression, which is deterministic
//! per build, is `just compression`'s.
//!
//! A call encodes a source whole at its mode's third rung, timing frames per second as swole
//! times any benchmark. It also records each frame's latency from the call that fed it:
//!
//! - `latency_first_ns`, the mean to its access unit's first byte;
//! - `latency_last_ns`, the mean to its last byte;
//! - `latency_max_ns`, the worst to its last byte;
//! - `delay_frames_max`, the most frames fed after a frame's own before its last byte came out,
//!   which wall-clock noise never moves and, on a live stream, costs a frame interval each.

use std::fmt;
use std::time::Instant;

use kodecs_h264_harness::Encoder;
use kodecs_h264_harness::encode::Settings;
use kodecs_h264_harness::source::{self, Source};
use kodecs_h264_reference::lineup::{self, Codec, Mode, PRESETS, Threads};
use kodecs_h264_reference::openh264;
use kodecs_h264_reference::x264::Preset;
use swole::{Counter, bench};

/// A benchmark's encoder, mode, source, and threads, named `<codec>[-qp|-intra]/<source>/<1|all>`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Case {
	codec: Codec,
	mode: Mode,
	source: String,
	threads: Threads,
}

impl fmt::Display for Case {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let mode = match self.mode {
			Mode::Live => "",
			Mode::LiveQp => "-qp",
			Mode::Intra => "-intra",
		};
		write!(f, "{}{mode}/{}/{}", self.codec, self.source, self.threads)
	}
}

fn cases() -> Vec<Case> {
	let mut cases = Vec::new();
	// 720p would repeat what 1080p says at a cost swole multiplies by every pass it measures.
	for source in source::sources().into_iter().filter(|name| name.ends_with("-1080p")) {
		let mut add = |codec, mode, threads| {
			cases.push(Case {
				codec,
				mode,
				source: source.clone(),
				threads,
			})
		};
		let x264 = |preset, sliced| Codec::X264 {
			preset,
			sliced,
			baseline: false,
		};
		for preset in PRESETS {
			add(x264(preset, false), Mode::Live, Threads::One);
			add(x264(preset, true), Mode::Live, Threads::All);
		}
		add(x264(Preset::Veryfast, false), Mode::Live, Threads::All);
		add(Codec::OpenH264, Mode::Live, Threads::One);
		// On one core this row would repeat the one-thread row, under the same name.
		if Threads::AtMost(openh264::MAX_THREADS).count() > 1 {
			add(Codec::OpenH264, Mode::Live, Threads::AtMost(openh264::MAX_THREADS));
		}
		for mode in [Mode::LiveQp, Mode::Intra] {
			for (codec, threads) in mode.codecs() {
				add(codec, mode, threads);
			}
		}
	}
	cases
}

/// A source loaded for a case.
struct Loaded {
	codec: Codec,
	source: Source,
	settings: Settings,
}

fn load(case: Case) -> Loaded {
	let source = Source::open(&case.source).unwrap_or_else(|err| panic!("reading {}: {err}", case.source));
	let settings = lineup::settings(&source, case.mode, case.mode.rungs(&source)[2], case.threads);
	Loaded {
		codec: case.codec,
		source,
		settings,
	}
}

/// Frames a call encodes.
fn frames(case: Case) -> u64 {
	load(case).source.frames.len() as u64
}

static LATENCY_FIRST: Counter = Counter::new("latency_first_ns");
static LATENCY_LAST: Counter = Counter::new("latency_last_ns");
static LATENCY_MAX: Counter = Counter::new("latency_max_ns");
static DELAY_MAX: Counter = Counter::new("delay_frames_max");

#[bench(args = cases(), setup = load, items = frames)]
fn speed(loaded: &Loaded) -> usize {
	let mut encoder = loaded.codec.open(&loaded.settings).expect("encoder opens");
	let frames = &loaded.source.frames;
	let mut sent: Vec<Instant> = Vec::with_capacity(frames.len());
	let mut started = vec![false; frames.len()];
	let (mut first, mut last, mut worst, mut delay, mut units) = (0, 0, 0, 0, 0);
	let mut receive = |encoder: &mut dyn Encoder, sent: &[Instant]| {
		while let Some(chunk) = encoder.receive().expect("encodes") {
			let id = chunk.id as usize;
			let latency = sent[id].elapsed().as_nanos() as u64;
			if !std::mem::replace(&mut started[id], true) {
				first += latency;
			}
			if chunk.last {
				last += latency;
				worst = worst.max(latency);
				// The frames fed after this one's, before its last byte came out.
				delay = delay.max(sent.len() - 1 - id);
				units += 1;
			}
		}
	};
	for (id, frame) in frames.iter().enumerate() {
		sent.push(Instant::now());
		encoder.send(&frame.picture(id as u64), false).expect("encodes");
		receive(encoder.as_mut(), &sent);
	}
	encoder.flush().expect("flushes");
	receive(encoder.as_mut(), &sent);

	let count = units.max(1) as u64;
	LATENCY_FIRST.add(first / count);
	LATENCY_LAST.add(last / count);
	LATENCY_MAX.add(worst);
	DELAY_MAX.add(delay as u64);
	units
}

fn main() {
	swole::main();
}
