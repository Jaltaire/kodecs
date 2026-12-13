//! Both kodecs-opus tiers encode moq-audio's settings into the same packets, with the same final
//! ranges, as C libopus 1.6.1.

use kodecs_opus_harness::stream::SPECS;
use kodecs_opus_harness::{Implementation, Version};

#[test]
fn packets_match_libopus() {
	let mut failures = Vec::new();
	// moq-audio encodes only mono and stereo.
	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let expected = spec.encode(Implementation::Libopus(Version::V1_6_1)).unwrap();
		for implementation in Implementation::KODECS {
			let actual = spec.encode(implementation).unwrap();
			let differs = |&i: &usize| {
				expected.packets[i] != actual.packets[i] || expected.final_ranges[i] != actual.final_ranges[i]
			};
			if let Some(index) = (0..expected.packets.len()).find(differs) {
				failures.push(format!(
					"{spec} {implementation}: packet {index} of {} differs",
					expected.packets.len()
				));
			}
		}
	}
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}
