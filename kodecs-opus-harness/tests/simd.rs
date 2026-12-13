//! The SIMD libopus build the benchmarks time decodes every stream as the scalar reference does,
//! within SIMD's rounding, so a miscompiled build fails here rather than timing garbage.
#![cfg(libopus_simd)]

use kodecs_opus_harness::stream::SPECS;
use kodecs_opus_harness::{Diff, Implementation, Pattern, Version, decode};

#[test]
fn decodes_match_reference() {
	let mut failures = Vec::new();
	for spec in SPECS {
		let stream = spec.reference();
		let config = stream.decoder(0);
		let mut reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
		let mut simd = Implementation::LibopusSimd(Version::V1_6_1).decoder(&config).unwrap();
		let expected = decode(reference.as_mut(), &config, &stream.packets, Pattern::Clean).unwrap();
		let actual = decode(simd.as_mut(), &config, &stream.packets, Pattern::Clean).unwrap();
		let diff = Diff::new(&expected, &actual);
		if diff.snr.is_nan() || diff.snr < 60.0 {
			failures.push(format!("{spec}: {diff}"));
		}
	}
	assert!(
		failures.is_empty(),
		"SIMD decodes stray from the reference:\n{}",
		failures.join("\n")
	);
}
