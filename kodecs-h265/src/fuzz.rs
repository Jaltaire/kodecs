//! The fuzz target's body, which the tests also run over the fixtures.

use std::io::Cursor;

use crate::{Nalu, NaluType, Parser, Sps, Vps, Vui};

/// The byte budget: larger than any NAL unit a fuzz input holds.
const MAX_BYTES: usize = 1 << 24;

/// Parses every NAL unit of an Annex B stream, checking what the parses must agree on.
pub fn stream(data: &[u8]) {
	let mut parser = Parser::new(MAX_BYTES);
	let mut cursor = Cursor::new(data);
	// The independent slice segment a dependent one inherits from.
	let mut independent = None;
	while let Ok(nalu) = Nalu::next(&mut cursor, MAX_BYTES) {
		match nalu.header.type_ {
			NaluType::Vps => {
				let _ = Vps::parse(nalu.as_ref(), MAX_BYTES);
				let _ = parser.parse_vps(&nalu);
			}
			NaluType::Sps => {
				let head = Sps::parse_without_vui(nalu.as_ref(), MAX_BYTES);
				if let Ok(sps) = Sps::parse(nalu.as_ref(), MAX_BYTES) {
					// Everything outside the VUI reads the same either way.
					let head = head.expect("an SPS that parses whole parses without its VUI");
					let without = Sps {
						vui_parameters_present_flag: false,
						vui_parameters: Vui::default(),
						..sps
					};
					assert_eq!(head, without);
				}
				let _ = parser.parse_sps(&nalu);
			}
			NaluType::Pps => {
				let _ = parser.parse_pps(&nalu);
			}
			kind if kind.is_slice() => {
				let bits = 8 * nalu.as_ref().len();
				let Ok(mut slice) = parser.parse_slice_header(nalu) else {
					continue;
				};
				let header = &slice.header;
				assert!(
					(header.header_bit_size as usize) < bits,
					"slice data follows the header"
				);
				if !header.dependent_slice_segment_flag {
					independent = Some(slice.header);
				} else if let Some(header) = independent.clone() {
					slice
						.replace_header(header)
						.expect("a dependent segment takes a header");
				}
			}
			_ => {}
		}
	}
}

#[cfg(test)]
mod tests {
	/// The fuzz body's checks hold over every fixture.
	#[test]
	fn fixtures() {
		for name in crate::tests::FIXTURES {
			super::stream(&crate::tests::fixture(name));
		}
	}

	/// Replays the inputs committed under `fuzz/regressions/h265/`, so a crash the fuzzer
	/// found stays fixed on the stable toolchain.
	#[test]
	fn regressions() {
		let dir =
			std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("fuzz/regressions/h265");
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			return;
		}
		for entry in std::fs::read_dir(&dir).expect("could not read the regression directory") {
			let path = entry.expect("could not read the regression directory").path();
			super::stream(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
