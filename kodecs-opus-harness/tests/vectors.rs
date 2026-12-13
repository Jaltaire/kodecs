//! Every checked implementation passes RFC 8251's test vectors under `opus_compare`, mono and
//! stereo, matches each packet's recorded final range as `opus_demo` checks, and decodes them as
//! C libopus 1.6.1 does by its oracle.

use kodecs_opus_harness::{Diff, Implementation, Version, vectors};

#[test]
fn rfc8251() {
	// A fresh directory, removed on drop, so neither concurrent runs nor one a kill left behind
	// share a decode's file.
	let scratch = tempfile::tempdir().unwrap();
	let scratch = scratch.path();
	// opus_compare takes seconds a vector, so each vector runs on its own thread.
	let failures: Vec<String> = std::thread::scope(|scope| {
		let vectors: Vec<_> = (1..=vectors::COUNT)
			.map(|number| scope.spawn(move || check(number, scratch)))
			.collect();
		vectors.into_iter().flat_map(|vector| vector.join().unwrap()).collect()
	});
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
		let expected_i16 = vectors::to_i16(&expected.pcm);
		for &implementation in Implementation::CHECKED {
			let actual = vectors::decode(implementation, number, channels).unwrap();
			let diff = Diff::new(&expected.pcm, &actual.pcm);
			// opus_compare reads 16-bit output and takes seconds, so it runs on kodecs-opus's and
			// on any other whose 16 bits differ from 1.6.1's.
			let pcm = vectors::to_i16(&actual.pcm);
			if implementation == Implementation::KodecsOpus || pcm != expected_i16 {
				let verdict = vectors::compare(number, channels, &pcm, scratch, false);
				if !verdict.pass {
					failures.push(format!(
						"testvector{number:02} {channels}ch {implementation} fails opus_compare: {verdict:?}"
					));
				}
			}
			if !actual.range_mismatches.is_empty() {
				failures.push(format!(
					"testvector{number:02} {channels}ch {implementation}: final range differs at packets {:?}",
					actual.range_mismatches
				));
			}
			// The vectors lose no packets.
			if !implementation.oracle().accepts(&diff, false) {
				failures.push(format!(
					"testvector{number:02} {channels}ch {implementation} strays from libopus 1.6.1: {diff}"
				));
			}
		}
	}
	failures
}
