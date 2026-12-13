//! Prints each encoder's BD-rate against x264 `medium` on one thread (`lineup::ANCHOR`), on
//! every raw source, by PSNR, SSIM, and VMAF: `just compression`.
//!
//! `just compression [mode] [source]` prints only the mode named as the tables are (`live`,
//! `live-qp`, or `intra`) and the sources whose names start with `source`, such as `camera`.
//!
//! Live streams use each source's bitrate ladder. The fixed-QP tables compare streams with P
//! pictures and streams with every picture intra. FFmpeg decodes each stream for scoring.
//! A negative BD-rate spends fewer bits than the anchor for the same quality.
//! Encoders on one thread code the same streams on any host, so the tables are
//! deterministic per build; x264's sliced threads run on every core, whose slices cost the
//! compression they report.

use kodecs_h264_harness::encode;
use kodecs_h264_harness::metrics::{self, Point};
use kodecs_h264_harness::source::{self, Source};
use kodecs_h264_reference::lineup::{self, ANCHOR, Codec, Mode, Threads};
use kodecs_h264_reference::{ffmpeg::Ffmpeg, vmaf};

/// A curve's points by PSNR, SSIM in dB, and VMAF.
struct Curve {
	psnr: Vec<Point>,
	ssim: Vec<Point>,
	vmaf: Vec<Point>,
}

/// Encodes `source` at every rung of `mode`, a rung a thread, and scores each stream.
fn curve(codec: Codec, mode: Mode, source: &Source, threads: Threads) -> Curve {
	let seconds = source.frames.len() as f64 * f64::from(source.fps.1) / f64::from(source.fps.0);
	let rungs: Vec<(f64, metrics::Quality, f64)> = std::thread::scope(|scope| {
		let rungs: Vec<_> = mode
			.rungs(source)
			.into_iter()
			.map(|rate| {
				scope.spawn(move || {
					let settings = lineup::settings(source, mode, rate, threads);
					let mut encoder = codec.open(&settings).expect("encoder opens");
					let encoded =
						encode::encode(encoder.as_mut(), source.frames.iter().map(|f| (f, false))).expect("encodes");
					let decoded = encode::decode(&encoded, &mut Ffmpeg::new().expect("FFmpeg opens")).expect("decodes");
					let quality = metrics::quality(&source.frames, &decoded);
					let vmaf = vmaf::score(&source.frames, &decoded, 1).expect("VMAF scores");
					(encoded.stream.len() as f64 * 8.0 / seconds, quality, vmaf)
				})
			})
			.collect();
		rungs
			.into_iter()
			.map(|rung| rung.join().expect("a rung encodes"))
			.collect()
	});
	let points = |quality: fn(&(f64, metrics::Quality, f64)) -> f64| {
		rungs
			.iter()
			.map(|rung| Point {
				rate: rung.0,
				quality: quality(rung),
			})
			.collect()
	};
	Curve {
		psnr: points(|rung| rung.1.psnr),
		ssim: points(|rung| rung.1.ssim_db()),
		vmaf: points(|rung| rung.2),
	}
}

fn main() {
	let mut args = std::env::args().skip(1);
	let (only_mode, only_source) = (args.next(), args.next());
	assert!(args.next().is_none(), "usage: compression [mode] [source]");
	let sources: Vec<_> = source::sources()
		.into_iter()
		.filter(|name| only_source.as_ref().is_none_or(|only| name.starts_with(only.as_str())))
		.collect();
	assert!(!sources.is_empty(), "no sources match {only_source:?}");
	let modes: Vec<_> = [Mode::Live, Mode::LiveQp, Mode::Intra]
		.into_iter()
		.filter(|mode| only_mode.as_ref().is_none_or(|only| *only == mode.to_string()))
		.collect();
	assert!(!modes.is_empty(), "no mode matches {only_mode:?}");
	for mode in modes {
		println!("{mode}: BD-rate against {ANCHOR} on one thread; negative spends fewer bits for the same quality");
		println!();
		println!(
			"{:<40} {:>8} {:>8} {:>8}",
			"encoder/source/threads", "PSNR", "SSIM", "VMAF"
		);
		for name in &sources {
			let source = Source::open(name).unwrap_or_else(|err| panic!("reading {name}: {err}"));
			let anchor = curve(ANCHOR, mode, &source, Threads::One);
			for (codec, threads) in mode.codecs() {
				let row = format!("{codec}/{name}/{threads}");
				let measured;
				let test = if codec == ANCHOR && threads == Threads::One {
					&anchor
				} else {
					measured = curve(codec, mode, &source, threads);
					&measured
				};
				let rate = |anchor: &[Point], test: &[Point], measure: &str| {
					let rate = metrics::bd_rate(anchor, test).unwrap_or_else(|| {
						panic!("{row}: no {measure} BD-rate, as a curve keeps under two points or they don't overlap: {test:?} against {anchor:?}")
					});
					format!("{:+.1}%", 100.0 * rate)
				};
				println!(
					"{row:<40} {:>8} {:>8} {:>8}",
					rate(&anchor.psnr, &test.psnr, "PSNR"),
					rate(&anchor.ssim, &test.ssim, "SSIM"),
					rate(&anchor.vmaf, &test.vmaf, "VMAF"),
				);
			}
		}
		println!();
	}
}
