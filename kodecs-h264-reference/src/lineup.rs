//! The encoders `benches/encode.rs` and `examples/compression.rs` compare, and the settings
//! they hold each to: x264 at `ultrafast`, `veryfast`, and `medium`, each tuned `zerolatency`,
//! OpenH264, and kodecs-h264, live at a bitrate or a fixed QP, or every picture intra.

use std::fmt;
use std::thread::available_parallelism;

use kodecs_h264_harness::encode::{Rate, Settings};
use kodecs_h264_harness::source::Source;
use kodecs_h264_harness::{Encoder, Result, kodecs};

use crate::{openh264, x264};

/// An encoder and its configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
	/// x264 at a preset, with sliced threads (`zerolatency`'s default, which trades compression
	/// for latency) or threads by frame.
	X264 {
		/// The preset.
		preset: x264::Preset,
		/// Whether threads slice each frame rather than coding successive frames.
		sliced: bool,
		/// Constrained Baseline, kodecs-h264's tools, rather than the preset's.
		baseline: bool,
	},
	/// OpenH264's real-time camera mode.
	OpenH264,
	/// kodecs-h264, whose rate buffer is a second long rather than [`Mode::Live`]'s one frame,
	/// so only at fixed QPs: [`Mode::LiveQp`] and [`Mode::Intra`].
	Kodecs,
}

/// What a comparison holds every encoder to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
	/// The live stream: an IDR picture then P pictures, at each rung of the source's bitrate
	/// [`ladder`].
	Live,
	/// One IDR picture followed by P pictures at each of [`QPS`], without rate control.
	LiveQp,
	/// Every picture intra, at each of [`QPS`].
	Intra,
}

/// The QPs a fixed-QP curve takes, those of the common test conditions video coding standards
/// compare tools at.
pub const QPS: [u8; 4] = [22, 27, 32, 37];

impl Mode {
	/// The rates a curve of `source` takes.
	pub fn rungs(self, source: &Source) -> [Rate; 4] {
		match self {
			Self::Live => {
				let frame = &source.frames[0];
				ladder(source).map(|rate| Rate::Bitrate((rate * (frame.width * frame.height) as f64) as u32))
			}
			Self::LiveQp | Self::Intra => QPS.map(Rate::Qp),
		}
	}

	/// The encoders the mode compares, each with its threads, [`ANCHOR`] among them.
	pub fn codecs(self) -> Vec<(Codec, Threads)> {
		let x264 = |preset, sliced, baseline| Codec::X264 {
			preset,
			sliced,
			baseline,
		};
		let mut codecs: Vec<_> = PRESETS.map(|preset| (x264(preset, false, false), Threads::One)).into();
		match self {
			Self::Live => {
				codecs.extend(PRESETS.map(|preset| (x264(preset, true, false), Threads::All)));
				codecs.push((Codec::OpenH264, Threads::One));
			}
			Self::LiveQp | Self::Intra => {
				codecs.push((x264(x264::Preset::Medium, false, true), Threads::One));
				codecs.push((Codec::OpenH264, Threads::One));
				codecs.push((Codec::Kodecs, Threads::One));
			}
		}
		codecs
	}
}

impl fmt::Display for Mode {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Live => "live",
			Self::LiveQp => "live-qp",
			Self::Intra => "intra",
		})
	}
}

/// x264's presets, fastest first.
pub const PRESETS: [x264::Preset; 3] = [x264::Preset::Ultrafast, x264::Preset::Veryfast, x264::Preset::Medium];

/// What every compression row is measured against, in every mode: x264 `medium` with its own
/// tools on one thread.
pub const ANCHOR: Codec = Codec::X264 {
	preset: x264::Preset::Medium,
	sliced: false,
	baseline: false,
};

impl fmt::Display for Codec {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::X264 {
				preset,
				sliced,
				baseline,
			} => {
				write!(f, "x264-{}", preset.name())?;
				if *baseline {
					f.write_str("-baseline")?;
				}
				if *sliced {
					f.write_str("-sliced")?;
				}
				Ok(())
			}
			Self::OpenH264 => write!(f, "openh264"),
			Self::Kodecs => write!(f, "kodecs-h264"),
		}
	}
}

impl Codec {
	/// Opens the encoder for `settings`, without x264's reconstruction, which costs it speed.
	pub fn open(self, settings: &Settings) -> Result<Box<dyn Encoder>> {
		Ok(match self {
			Self::X264 {
				preset,
				sliced,
				baseline,
			} => Box::new(x264::Encoder::new(
				settings,
				x264::Config {
					preset,
					sliced,
					baseline,
					reconstruct: false,
				},
			)?),
			Self::OpenH264 => Box::new(openh264::Encoder::new(settings)?),
			Self::Kodecs => Box::new(kodecs::Encoder::new(settings)?),
		})
	}
}

/// One thread, or every core the host has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Threads {
	/// One thread, which codes the same stream on any host.
	One,
	/// A thread per core.
	All,
	/// A thread per core, up to this many.
	AtMost(usize),
}

impl Threads {
	/// How many.
	pub fn count(self) -> usize {
		match self {
			Self::One => 1,
			Self::All => available_parallelism().map_or(1, |n| n.get()),
			Self::AtMost(most) => Self::All.count().min(most),
		}
	}
}

impl fmt::Display for Threads {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::One => f.write_str("1"),
			Self::All => f.write_str("all"),
			Self::AtMost(_) => write!(f, "{}", self.count()),
		}
	}
}

/// The bitrates a source's curve takes, in bits per second per pixel of a frame: the camera's
/// from 1 to 5 Mbit/s at 720p; the screen's, whose mostly still text the encoders code in far
/// fewer bits, from 0.14 to 0.8, below where they stop spending what they are given; and the
/// slides', from 0.28 to 4.4, since a one-frame rate buffer starves x264's picture at each slide
/// change while OpenH264, which has none, overshoots, and lower rungs leave their curves no
/// quality in common.
///
/// # Panics
///
/// For a source of another kind, which needs a ladder of its own.
pub fn ladder(source: &Source) -> [f64; 4] {
	match source.name.split('-').next() {
		Some("camera") => [1.1, 1.9, 3.3, 5.4],
		Some("screen") => [0.15, 0.27, 0.48, 0.85],
		Some("slides") => [0.3, 0.8, 2.0, 4.8],
		_ => panic!("no bitrate ladder for {}", source.name),
	}
}

/// `source`'s settings in `mode` at `rate`, one of its [`Mode::rungs`].
pub fn settings(source: &Source, mode: Mode, rate: Rate, threads: Threads) -> Settings {
	let frame = &source.frames[0];
	Settings {
		width: frame.width,
		height: frame.height,
		fps: source.fps,
		rate,
		intra: mode == Mode::Intra,
		threads: threads.count(),
	}
}
