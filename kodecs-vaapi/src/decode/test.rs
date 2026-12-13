use super::copy_plane;

#[test]
fn a_plane_copies_without_its_padding() {
	// Two rows of three bytes at offset 1, with a pitch of four.
	let src = [0, 1, 2, 3, 0, 4, 5, 6];
	let mut dst = [0; 6];
	copy_plane(&mut dst, &src, 1, 4, 3, 2).expect("the plane holds both rows");
	assert_eq!(dst, [1, 2, 3, 4, 5, 6]);
}

/// The driver picks the offset and pitch, so a plane past the address space is refused, not wrapped.
#[test]
fn a_plane_past_usize_is_refused() {
	let src = [0; 64];
	let mut dst = [0; 8];
	for (offset, pitch) in [(usize::MAX, 4), (0, usize::MAX), (usize::MAX - 4, 2)] {
		copy_plane(&mut dst, &src, offset, pitch, 2, 4).expect_err("an overflowing plane must be refused");
	}
}

#[test]
fn a_plane_larger_than_its_destination_is_refused() {
	let src = [0; 64];
	let mut dst = [0; 7];
	copy_plane(&mut dst, &src, 0, 4, 2, 4).expect_err("eight bytes do not fit seven");
}

/// An access unit that bumps a picture out of the DPB and then fails hands that picture back
/// with its error, from both entry points, instead of queueing a surface for the next call.
#[test]
fn a_failed_access_unit_returns_the_pictures_due() {
	use crate::codec::Codec;
	use crate::decode::{probe, DecodeExportedError, Decoder};
	use crate::mock::{Mock, State};

	let path = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
		.join("../kodecs-h265/tests/data/main_64x64_bframes_10f.h265");
	let stream = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
	// The parameter sets and the IDR picture, an end of sequence that bumps it out of the DPB,
	// then a truncated SPS that fails to parse.
	let mut unit = stream[..3293].to_vec();
	unit.extend_from_slice(&[0, 0, 1, 0x4a, 0x01, 0, 0, 1, 0x42, 0x01, 0xff, 0xff, 0xff]);

	let (display, mock) = Mock::open(State::default());
	probe(&display, Codec::H265).expect("the fake decodes H.265");
	let mut decoder = Decoder::from_display(display, Codec::H265);

	let failed = decoder.decode(&unit, 0).expect_err("a truncated SPS decodes");
	let timestamps: Vec<_> = failed.frames.iter().map(|frame| frame.timestamp).collect();
	assert_eq!(timestamps, [0]);
	let alternate = format!("{failed:#}");
	assert!(alternate.starts_with("decode the access unit: "), "{alternate}");
	// Through `?`, the cause stays reachable in the chain and prints once.
	let error = anyhow::Error::from(failed);
	assert_eq!(format!("{error:#}"), alternate);
	assert_eq!(error.to_string(), "decode the access unit");
	assert!(error.chain().count() > 1, "the cause is missing from {error:#}");

	let failed = match decoder.decode_exported(&unit, 1) {
		Err(DecodeExportedError::Decode(failed)) => failed,
		other => panic!("a truncated SPS is a decode failure: {other:?}"),
	};
	let timestamps: Vec<_> = failed.frames.iter().map(|frame| frame.timestamp).collect();
	assert_eq!(timestamps, [1]);
	drop(failed);

	assert!(decoder.flush().expect("the fake downloads").is_empty());
	drop(decoder);
	assert!(mock.state().terminated(), "the display outlived the decoder");
}
