#![warn(missing_docs)]

//! H.264 bitstream syntax: NAL units, sequence parameter sets with their VUI and HRD, picture
//! parameter sets, and slice headers, read and written, a [`Decoder`] for streams up to High
//! profile, and an [`Encoder`] of Constrained Baseline I and P frames.
//!
//! Section numbers refer to ITU-T H.264 (08/2024). The parsers take frames and fields (PAFF and
//! MBAFF), 4:0:0 to 4:4:4, and bit depths up to 14, as timestamp derivation and remuxing need.
//! They refuse malformed input, frames larger than their level allows, slice groups, data
//! partitions B and C, and the SVC and MVC extensions with an [`Error`] instead of panicking,
//! since a bitstream is untrusted.
//! [`Sps::check_decoder_scope`] tells a decoder whether a sequence is progressive 8-bit 4:2:0
//! within its level. [`SpsMetadata`] reads catalog fields from any SPS, keeping them when its
//! VUI is damaged.
//!
//! The [`Decoder`] takes progressive 8-bit 4:2:0 streams up to High profile and returns
//! [`Picture`]s in output order. It supports CAVLC and CABAC, I, P, and B slices, weighted
//! prediction, 8x8 transforms and intra prediction, and scaling matrices. It takes NAL
//! units whole or in pieces as they arrive, decoding every macroblock each piece completes, and
//! outputs a picture at its last macroblock when the stream needs no reordering. It decodes the
//! base layer of an SVC or MVC stream, skipping the extensions' NAL units as the spec has a
//! decoder without them do.
//!
//! The [`Encoder`] writes Constrained Baseline streams at a fixed QP or a target bitrate,
//! variable or constant, as [`encode::Rate`] picks. The first frame and
//! requested key frames are IDR pictures. Each P picture predicts from the preceding
//! [`Encoder::reconstruction`], built with the decoder's prediction, transforms and deblocking.
//!
//! The decoder and encoder sit behind the default `decode` and `encode` features; without them
//! the crate is the syntax alone.
//!
//! ```
//! // libx264's Constrained Baseline SPS for 64x64 pictures at 30 fps.
//! let sps = kodecs_h264::Sps::parse(
//!     &[
//!         0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x26, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03,
//!         0x00, 0xf0, 0x3c, 0x48, 0x99, 0x20,
//!     ],
//!     1 << 20,
//! )?;
//! assert_eq!((sps.width_mbs, sps.height_mbs), (4, 4));
//! assert_eq!(sps.vui.and_then(|vui| vui.timing).map(|t| t.time_scale), Some(60));
//! # Ok::<(), kodecs_h264::Error>(())
//! ```

#[cfg(feature = "decode")]
mod decode;
#[cfg(all(feature = "encode", not(verus_keep_ghost)))]
pub mod encode;
#[cfg(all(any(test, fuzzing), feature = "decode"))]
#[doc(hidden)]
pub mod fuzz;
#[cfg(feature = "internals")]
pub mod internals;
#[cfg(test)]
mod rng;
mod syntax;

#[cfg(feature = "decode")]
pub use decode::{Decoder, Decoding, Picture, PlaneRef};
#[cfg(all(feature = "encode", not(verus_keep_ghost)))]
pub use encode::Encoder;
pub use syntax::*;

#[cfg(test)]
mod tests {
	use super::*;

	/// The streams under `tests/data`: from libx264 and openh264, and the headers of a 1080i
	/// broadcast capture, `kyrion_1080i_headers.h264`, whose slices keep 40 bytes each.
	pub(crate) const FIXTURES: [&str; 14] = [
		"bframes_64x64_pattern_30f.h264",
		"gray_64x64_4f.h264",
		"high10_64x64_6f.h264",
		"high422_interlaced_64x64_6f.h264",
		"high444_cqm_64x64_6f.h264",
		"high444_lossless_64x64_2f.h264",
		"idr_64x64_blue_2f.h264",
		"kyrion_1080i_headers.h264",
		"main_64x64_yellow_5f.h264",
		"main_poc0_64x64_pattern_5f.h264",
		"mbaff_64x64_8f.h264",
		"overlevel_512x16_4f.h264",
		"seq_100x66_pattern_5f.h264",
		"seq_64x64_pattern_5f.h264",
	];

	/// Every NAL unit of every fixture parses, slices against the parameter sets before them.
	#[test]
	fn fixtures_parse() {
		for name in FIXTURES {
			let data = std::fs::read(
				std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
					.join("tests/data")
					.join(name),
			)
			.unwrap();
			let mut parser = Parser::new(1 << 20);
			let mut stream = &data[..];
			let mut slices = 0;
			while let Some(unit) = parser.next(&mut stream).unwrap() {
				slices += usize::from(matches!(unit, Unit::Slice { .. }));
			}
			assert!(slices > 0, "{name} holds slices");
		}
	}
}
