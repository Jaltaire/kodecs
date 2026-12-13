//! Test support, enabled by the `fuzz` feature: the fuzz target bodies and their seeds.
//!
//! `vaapi_h264` and `vaapi_h265` feed an Annex B stream through [`Decoder`] on the fake driver
//! in `mock.rs`, so the parameter sets, slice headers, reference marking, order counts, DPB,
//! and the picture and slice parameters a hostile stream drives all run without a GPU. Besides
//! not panicking or overflowing, the fake checks every libva call the decoder makes against the
//! objects it made (see `mock.rs`), and the body checks what comes out: each picture's size and
//! timestamp, that no surface a caller holds is decoded into, that the surfaces alive stay within
//! what the DPB needs, and that nothing outlives the decoder.
//!
//! The bodies live here rather than in `fuzz/fuzz_targets/` so the tests replay them on stable,
//! and so they can reach the fake and crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for the workflow.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;

use crate::codec::Codec;
use crate::decode::{probe, DecodeExportedError, Decoder, ExportedFrame, Frame};
use crate::mock::{Mock, State};

/// One fuzz target body: it returns whether any picture came out.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("vaapi_h264", h264), ("vaapi_h265", h265)];

/// The most frames either codec's DPB holds.
const MAX_DPB_FRAMES: usize = 16;

/// An H.264 stream decoded on the fake driver.
///
/// The first byte picks how the rest is fed and how pictures come out: bits 0-1 cut the stream
/// (0 keeps it whole, 2 cuts each NAL unit, otherwise each picture), bits 2-3 pick downloads
/// through a derived image, through a copied image, exports, or exports then downloaded, and
/// bits 4-7 how many exported frames the caller keeps holding.
pub fn h264(data: &[u8]) -> bool {
	run(Codec::H264, data).is_some_and(|pictures| pictures > 0)
}

/// An H.265 stream decoded on the fake driver, as [`h264`] decodes H.264.
pub fn h265(data: &[u8]) -> bool {
	run(Codec::H265, data).is_some_and(|pictures| pictures > 0)
}

/// How a stream is cut into the access units the decoder is handed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Split {
	/// The whole stream as one unit.
	Whole,
	/// One unit per picture, cut before each picture's first slice.
	Pictures,
	/// One unit per NAL unit.
	Units,
}

/// How decoded pictures leave the decoder.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
	/// Downloaded through `vaDeriveImage`.
	Derive,
	/// Downloaded through `vaCreateImage` and `vaGetImage`, as on a driver that cannot derive.
	Copy,
	/// Exported as DRM PRIME descriptors.
	Export,
	/// Exported, then each downloaded from its export.
	ExportDownload,
}

/// What the input's first byte selects: bits 0-1 the [`Split`] (0 whole, 2 per NAL unit,
/// otherwise per picture), bits 2-3 the [`Output`] in declaration order, and bits 4-7 how many
/// exported frames the caller keeps holding, the oldest let go first.
#[derive(Clone, Copy)]
struct Mode {
	split: Split,
	output: Output,
	keep: usize,
}

impl Mode {
	fn new(byte: u8) -> Self {
		Self {
			split: match byte & 3 {
				0 => Split::Whole,
				2 => Split::Units,
				_ => Split::Pictures,
			},
			output: match (byte >> 2) & 3 {
				0 => Output::Derive,
				1 => Output::Copy,
				2 => Output::Export,
				_ => Output::ExportDownload,
			},
			keep: usize::from(byte >> 4),
		}
	}
}

/// Decodes `data` as [`h264`] describes, returning how many pictures came out, or `None` for an empty input.
fn run(codec: Codec, data: &[u8]) -> Option<usize> {
	let (&mode, stream) = data.split_first()?;
	let mode = Mode::new(mode);
	let (display, mock) = Mock::open(State {
		fail_derive: mode.output == Output::Copy,
		..Default::default()
	});
	probe(&display, codec).expect("the fake decodes both codecs");
	let mut decoder = Decoder::from_display(display, codec);
	let mut sink = Sink {
		mode,
		held: VecDeque::new(),
		timestamps: HashSet::new(),
		pictures: 0,
	};

	let units = units(codec, mode.split, stream);
	for (index, unit) in units.iter().enumerate() {
		let timestamp = index as u64;
		mock.state().held = sink.held.iter().map(ExportedFrame::surface_id).collect();
		// A stream error drops the unit but still hands back the pictures already due; the fake
		// never fails a download or an export.
		match mode.output {
			Output::Derive | Output::Copy => {
				let frames = decoder.decode(unit, timestamp).unwrap_or_else(|err| err.frames);
				frames.iter().for_each(|frame| sink.frame(frame, timestamp));
			}
			Output::Export | Output::ExportDownload => {
				let frames = match decoder.decode_exported(unit, timestamp) {
					Ok(frames) => frames,
					Err(DecodeExportedError::Decode(err)) => err.frames,
					Err(DecodeExportedError::Export(err)) => panic!("the fake exports every picture: {err}"),
				};
				sink.exported(frames, timestamp);
			}
		}
		// Every call empties the queue, failed ones included, so what is left is the DPB, the
		// pool's free surfaces, each at most a picture over the DPB, and what the caller holds.
		let live = mock.state().live_surfaces();
		assert!(
			live <= 2 * (MAX_DPB_FRAMES + 1) + sink.held.len(),
			"{live} surfaces alive with {} held",
			sink.held.len()
		);
	}

	// The tail, which a second flush finds already gone.
	let timestamp = units.len() as u64;
	mock.state().held = sink.held.iter().map(ExportedFrame::surface_id).collect();
	match mode.output {
		Output::Derive | Output::Copy => {
			let frames = decoder.flush().expect("the fake downloads every picture");
			frames.iter().for_each(|frame| sink.frame(frame, timestamp));
			let again = decoder.flush().expect("the fake downloads every picture");
			assert!(again.is_empty(), "a second flush returned {} pictures", again.len());
		}
		Output::Export | Output::ExportDownload => {
			let frames = decoder.flush_exported().expect("the fake exports every picture");
			sink.exported(frames, timestamp);
			let again = decoder.flush_exported().expect("the fake exports every picture");
			assert!(again.is_empty(), "a second flush returned {} pictures", again.len());
		}
	}

	drop(decoder);
	drop(sink.held);
	assert!(
		mock.state().terminated(),
		"the display outlived the decoder and its frames"
	);
	Some(sink.pictures)
}

/// What the caller does with the pictures that come out.
struct Sink {
	mode: Mode,
	/// The exported frames still held, oldest first.
	held: VecDeque<ExportedFrame>,
	/// The timestamps output so far.
	timestamps: HashSet<u64>,
	pictures: usize,
}

impl Sink {
	/// Checks a picture that came out of the unit at `timestamp`, or the flush after the last.
	fn picture(&mut self, (width, height): (u32, u32), picture: u64, timestamp: u64) {
		assert!(width > 0 && height > 0, "a {width}x{height} picture");
		assert!(
			picture <= timestamp,
			"a picture from unit {picture} came out of unit {timestamp}"
		);
		// A unit of a split stream starts at most one picture, so each comes out once.
		if self.mode.split != Split::Whole {
			assert!(
				self.timestamps.insert(picture),
				"the picture of unit {picture} came out twice"
			);
		}
		self.pictures += 1;
	}

	/// Checks a downloaded picture.
	fn frame(&mut self, frame: &Frame, timestamp: u64) {
		self.picture((frame.width, frame.height), frame.timestamp, timestamp);
		let (width, height) = (frame.width as usize, frame.height as usize);
		assert_eq!(
			frame.data.len(),
			width * height + width * (height / 2),
			"a {width}x{height} NV12 picture"
		);
	}

	/// Checks exported pictures, downloading each if the mode says to, and holds on to them.
	fn exported(&mut self, frames: Vec<ExportedFrame>, timestamp: u64) {
		for frame in frames {
			self.picture((frame.width, frame.height), frame.timestamp, timestamp);
			let descriptor = &frame.descriptor;
			assert!(
				descriptor.width >= frame.width && descriptor.height >= frame.height,
				"a {}x{} picture exported from a {}x{} surface",
				frame.width,
				frame.height,
				descriptor.width,
				descriptor.height
			);
			if self.mode.output == Output::ExportDownload {
				let downloaded = frame.download().expect("the fake downloads every picture");
				assert_eq!(
					(downloaded.width, downloaded.height, downloaded.timestamp),
					(frame.width, frame.height, frame.timestamp),
					"the download is of another picture"
				);
			}
			self.held.push_back(frame);
		}
		while self.held.len() > self.mode.keep {
			self.held.pop_front();
		}
	}
}

/// Cuts `stream` into the units `split` says, each NAL unit keeping its start code.
fn units(codec: Codec, split: Split, stream: &[u8]) -> Vec<&[u8]> {
	let starts: Vec<usize> = stream
		.windows(3)
		.enumerate()
		.filter(|(_, window)| *window == [0, 0, 1])
		.map(|(at, _)| at)
		.collect();
	if split == Split::Whole || starts.is_empty() {
		return vec![stream];
	}

	let mut units = Vec::new();
	// Bytes before the first start code ride along with the first unit.
	let mut unit = 0;
	let (mut has_slice, mut last_slice) = (false, false);
	for (index, &start) in starts.iter().enumerate() {
		let end = starts.get(index + 1).copied().unwrap_or(stream.len());
		let (slice, first) = classify(codec, &stream[start + 3..end]);
		let cut = match split {
			Split::Units => index > 0,
			// A slice that starts a picture, or any slice after something else, such as an
			// end of sequence that finished the picture before it.
			_ => has_slice && slice && (first || !last_slice),
		};
		if cut {
			units.push(&stream[unit..start]);
			unit = start;
			has_slice = false;
		}
		has_slice |= slice;
		last_slice = slice;
	}
	units.push(&stream[unit..]);
	units
}

/// Whether `nalu` is a slice, and if so whether it is the first of its picture.
fn classify(codec: Codec, nalu: &[u8]) -> (bool, bool) {
	let bit = |at: usize| nalu.get(at).is_some_and(|byte| byte & 0x80 != 0);
	match (codec, nalu.first()) {
		(_, None) => (false, false),
		// A slice's first_mb_in_slice is 0, coded as a lone 1 bit, only in a picture's first slice.
		(Codec::H264, Some(header)) => ((1..=5).contains(&(header & 0x1f)), bit(1)),
		// first_slice_segment_in_pic_flag leads an H.265 slice after its two-byte header.
		(Codec::H265, Some(header)) => ((header >> 1) & 0x3f < 32, bit(2)),
	}
}

/// One input to start a target from.
pub struct Seed {
	/// The target it feeds, a key of [`TARGETS`].
	pub target: &'static str,
	/// The input, mode byte included.
	pub data: Vec<u8>,
}

/// The decodable streams under the codec crates' `tests/data`, by target, with how many pictures each holds.
const STREAMS: &[(&str, &str, usize)] = &[
	(
		"vaapi_h264",
		"kodecs-h264/tests/data/bframes_64x64_pattern_30f.h264",
		30,
	),
	("vaapi_h264", "kodecs-h264/tests/data/idr_64x64_blue_2f.h264", 2),
	("vaapi_h264", "kodecs-h264/tests/data/main_64x64_yellow_5f.h264", 5),
	(
		"vaapi_h264",
		"kodecs-h264/tests/data/main_poc0_64x64_pattern_5f.h264",
		5,
	),
	("vaapi_h264", "kodecs-h264/tests/data/seq_100x66_pattern_5f.h264", 5),
	("vaapi_h264", "kodecs-h264/tests/data/seq_64x64_pattern_5f.h264", 5),
	(
		"vaapi_h265",
		"kodecs-h265/tests/data/main_200x130_wpp_slices_5f.h265",
		5,
	),
	("vaapi_h265", "kodecs-h265/tests/data/main_64x64_bframes_10f.h265", 10),
	("vaapi_h265", "kodecs-h265/tests/data/main_64x64_weightp_8f.h265", 8),
];

/// The modes each stream is seeded in: per picture downloaded, whole and copied, per NAL unit
/// exported with two held, and per picture exported and downloaded with one held.
const MODES: [u8; 4] = [0x01, 0x04, 0x2a, 0x1d];

/// The starting corpus: the decodable streams in kodecs-h264's and kodecs-h265's test data,
/// each in a few modes.
///
/// It reads them from the workspace this crate is built in, so it works only from a checkout.
pub fn seeds() -> Vec<Seed> {
	let workspace =
		PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR")).join("..");
	let mut seeds = Vec::new();
	for &(target, path, _) in STREAMS {
		let stream = std::fs::read(workspace.join(path)).unwrap_or_else(|e| panic!("read {path}: {e}"));
		for mode in MODES {
			let mut data = vec![mode];
			data.extend_from_slice(&stream);
			seeds.push(Seed { target, data });
		}
	}
	seeds
}

#[cfg(test)]
mod test;
