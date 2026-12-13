//! The differential fuzz target over its checked-in corpus: kodecs-h264's test streams, linked as
//! `tests/data`, and each input the fuzzer found failing, under `fuzz/regressions/differential/`.

use std::path::PathBuf;

use kodecs_h264_harness::in_scope;
use kodecs_h264_harness::kodecs::Kodecs;
use kodecs_h264_reference::fuzz::{decode, differential};

/// The streams in `tests/data` that kodecs-h264's parser tests take beyond the decoder's scope,
/// on which the target only runs the candidate. The rest must be in scope, so it compares them.
const OUT_OF_SCOPE: [&str; 8] = [
	"gray_64x64_4f.h264",
	"high10_64x64_6f.h264",
	"high422_interlaced_64x64_6f.h264",
	"high444_cqm_64x64_6f.h264",
	"high444_lossless_64x64_2f.h264",
	"kyrion_1080i_headers.h264",
	"mbaff_64x64_8f.h264",
	"overlevel_512x16_4f.h264",
];

#[test]
fn corpus() {
	let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
	let mut inputs = 0;
	let mut decoded = 0;
	for dir in [root.join("tests/data"), root.join("fuzz/regressions/differential")] {
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("checking the corpus directory") {
			continue;
		}
		for entry in std::fs::read_dir(&dir).expect("reading the corpus directory") {
			let path = entry.expect("reading the corpus directory").path();
			let streams = dir.ends_with("tests/data");
			// kodecs-h264's tests keep other data beside its streams, such as `slices.tsv`.
			if streams && path.extension().is_none_or(|ext| ext != "h264") {
				continue;
			}
			let data = std::fs::read(&path).expect("reading a corpus input");
			if streams {
				let name = path.file_name().unwrap().to_str().unwrap();
				assert_eq!(in_scope(&data), !OUT_OF_SCOPE.contains(&name), "{name} in scope");
				// The target compares a stream only where kodecs-h264 decodes it, so each valid one
				// in its tools must.
				if in_scope(&data) {
					decode(&mut Kodecs::new(), &data).unwrap_or_else(|err| panic!("{name}: {err}"));
					decoded += 1;
				}
			}
			differential(&data);
			inputs += 1;
		}
	}
	assert!(inputs > 0, "the corpus holds inputs");
	assert!(decoded > 0, "the corpus holds streams kodecs-h264 decodes");
}
