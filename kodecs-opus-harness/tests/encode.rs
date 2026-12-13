//! Every checked implementation encodes moq-audio's settings as C libopus 1.6.1 does by its
//! oracle: exact implementations into the same packets, with the same final ranges; close ones
//! into packets C libopus decodes with the encoder's final ranges, at the reference's size and
//! close to its decoded output.

use kodecs_opus_harness::stream::{SPECS, Spec, Stream};
use kodecs_opus_harness::{Diff, Implementation, Oracle, Pattern, Version, decode};

const REFERENCE: Implementation = Implementation::Libopus(Version::V1_6_1);

#[test]
fn packets_match_libopus() {
	let mut failures = Vec::new();
	// moq-audio encodes only mono and stereo.
	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let expected = spec.encode(REFERENCE).unwrap();
		for &implementation in Implementation::CHECKED {
			let actual = spec.encode(implementation).unwrap();
			match implementation.oracle() {
				Oracle::Exact => {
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
				Oracle::Close => close(spec, implementation, &expected, &actual, &mut failures),
			}
		}
	}
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}

/// Check `actual`, encoded by a close `implementation`, against the reference's `expected`
/// and, when it is another, C libopus's own SIMD encode.
fn close(spec: &Spec, implementation: Implementation, expected: &Stream, actual: &Stream, failures: &mut Vec<String>) {
	let label = format!("{spec} {implementation}");
	let config = actual.decoder(0);
	let channels = config.mapping.table.len();

	// Every packet decodes in C libopus, to the frame encoded, with the encoder's final range.
	let mut reference = REFERENCE.decoder(&config).unwrap();
	let mut pcm = vec![0.0; kodecs_opus_harness::MAX_FRAME * channels];
	let mut ours = Vec::new();
	let frame = spec.frame * config.sample_rate as usize / spec.encoder.sample_rate as usize;
	for (index, (packet, &range)) in actual.packets.iter().zip(&actual.final_ranges).enumerate() {
		match reference.decode(packet, &mut pcm) {
			Ok(samples) if samples == frame => ours.extend_from_slice(&pcm[..samples * channels]),
			result => {
				failures.push(format!("{label}: C libopus decodes packet {index} as {result:?}"));
				return;
			}
		}
		let decoded = reference.final_range().unwrap();
		if decoded != range {
			failures.push(format!(
				"{label}: packet {index} final range {range:#x}, C libopus decodes {decoded:#x}"
			));
			return;
		}
	}

	let decoded = |stream: &Stream| {
		let mut decoder = REFERENCE.decoder(&config).unwrap();
		decode(decoder.as_mut(), &config, &stream.packets, Pattern::Clean).unwrap()
	};
	let size = |stream: &Stream| stream.packets.iter().map(Vec::len).sum::<usize>() as f64;
	#[cfg(libopus_simd)]
	let simd = Implementation::LibopusSimd(Version::V1_6_1);
	#[cfg(libopus_simd)]
	let simd_stream = (implementation != simd).then(|| spec.encode(simd).unwrap());
	#[cfg_attr(not(libopus_simd), expect(unused_mut, reason = "only C libopus with SIMD adds one"))]
	let mut baselines = vec![(REFERENCE, expected)];
	#[cfg(libopus_simd)]
	baselines.extend(simd_stream.as_ref().map(|stream| (simd, stream)));
	for (baseline, stream) in baselines {
		let ratio = size(actual) / size(stream) - 1.0;
		if ratio.abs() > Oracle::MAX_SIZE_RATIO {
			failures.push(format!("{label}: {:+.2}% the size of {baseline}'s", ratio * 100.0));
		}
		let diff = Diff::new(&decoded(stream), &ours);
		if diff.snr < Oracle::MIN_ENCODE_SNR {
			failures.push(format!("{label}: decodes far from {baseline}'s: {diff}"));
		}
	}
}
