//! Both kodecs-opus tiers pass RFC 8251's test vectors under `opus_compare`, mono and stereo,
//! match each packet's recorded final range as `opus_demo` checks, and decode them bit for bit
//! as C libopus 1.6.1 does.

use kodecs_opus_harness::{Diff, Implementation, Version, vectors};

#[test]
fn rfc8251() {
	// Our own directory, so concurrent runs of this test never share a decode's file.
	let scratch = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("vectors-{}", std::process::id()));
	std::fs::create_dir(&scratch).unwrap();
	let scratch = scratch.as_path();
	// opus_compare takes seconds a vector, so each vector runs on its own thread.
	let failures: Vec<String> = std::thread::scope(|scope| {
		let vectors: Vec<_> = (1..=vectors::COUNT)
			.map(|number| scope.spawn(move || check(number, scratch)))
			.collect();
		vectors.into_iter().flat_map(|vector| vector.join().unwrap()).collect()
	});
	std::fs::remove_dir(scratch).unwrap();
	assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn check(number: usize, scratch: &std::path::Path) -> Vec<String> {
	let mut failures = Vec::new();
	for channels in [1, 2] {
		let expected = vectors::decode(Implementation::Libopus(Version::V1_6_1), number, channels).unwrap();
		// The reference itself checks the vector's ranges, so a misread `.bit` file fails here.
		if !expected.range_mismatches.is_empty() {
			failures.push(format!(
				"testvector{number:02} {channels}ch: libopus 1.6.1's final range differs at packets {:?}",
				expected.range_mismatches
			));
		}
		for implementation in Implementation::KODECS {
			let actual = vectors::decode(implementation, number, channels).unwrap();
			// The tiers must decode identically, so opus_compare, which takes seconds, runs on one.
			if implementation == Implementation::KodecsOpus {
				let verdict = vectors::compare(number, channels, &vectors::to_i16(&actual.pcm), scratch, false);
				if !verdict.pass {
					failures.push(format!(
						"testvector{number:02} {channels}ch fails opus_compare: {verdict:?}"
					));
				}
			}
			if !actual.range_mismatches.is_empty() {
				failures.push(format!(
					"testvector{number:02} {channels}ch {implementation}: final range differs at packets {:?}",
					actual.range_mismatches
				));
			}
			let diff = Diff::new(&expected.pcm, &actual.pcm);
			if !diff.exact() {
				failures.push(format!(
					"testvector{number:02} {channels}ch {implementation} differs from libopus 1.6.1: {diff}"
				));
			}
		}
	}
	failures
}
