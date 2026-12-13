//! The h265_differential fuzz target over its checked-in corpus: kodecs-h265's test streams,
//! linked as `fuzz/seeds/h265_differential`, and each input the fuzzer found failing, under
//! `fuzz/regressions/h265_differential/`.

use std::io::Cursor;
use std::path::PathBuf;

use kodecs_h264_reference::h265::differential;
use kodecs_h265::{Nalu, NaluType, Parser};

const MAX_BYTES: usize = 1 << 24;

/// The independent slice segments of a valid stream.
fn independent_segments(stream: &[u8]) -> usize {
	let mut parser = Parser::new(MAX_BYTES);
	let mut cursor = Cursor::new(stream);
	let mut segments = 0;
	while let Ok(nalu) = Nalu::next(&mut cursor, MAX_BYTES) {
		match nalu.header.type_ {
			NaluType::Vps => drop(parser.parse_vps(&nalu).unwrap()),
			NaluType::Sps => drop(parser.parse_sps(&nalu).unwrap()),
			NaluType::Pps => drop(parser.parse_pps(&nalu).unwrap()),
			kind if kind.is_slice() => {
				let slice = parser.parse_slice_header(nalu).unwrap();
				segments += usize::from(!slice.header.dependent_slice_segment_flag);
			}
			_ => {}
		}
	}
	segments
}

#[test]
fn corpus() {
	let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"));
	let mut seeds = 0;
	for dir in ["fuzz/seeds/h265_differential", "fuzz/regressions/h265_differential"] {
		let dir = root.join(dir);
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("checking the corpus directory") {
			continue;
		}
		let is_seeds = dir.ends_with("seeds/h265_differential");
		for entry in std::fs::read_dir(&dir).expect("reading the corpus directory") {
			let path = entry.expect("reading the corpus directory").path();
			let data = std::fs::read(&path).expect("reading a corpus input");
			let compared = differential(&data);
			// FFmpeg reads every valid stream cleanly, so the target compares each segment.
			if is_seeds {
				assert_eq!(compared, independent_segments(&data), "{}", path.display());
				seeds += 1;
			}
		}
	}
	assert!(seeds > 0, "the corpus holds kodecs-h265's streams");
}
