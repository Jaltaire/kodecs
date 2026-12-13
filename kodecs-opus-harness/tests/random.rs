//! Differential checks of random payloads against C libopus 1.6.1.

use kodecs_opus_harness::{Decode, DecoderConfig, Diff, Implementation, Mapping, Version};

/// C libopus's decoder, and each kodecs-opus tier's.
type Decoders = (Box<dyn Decode>, Vec<(Implementation, Box<dyn Decode>)>);

fn decoders(sample_rate: u32, channels: u8) -> Decoders {
	let config = DecoderConfig {
		sample_rate,
		mapping: Mapping::family0(channels).unwrap(),
		gain: 0,
	};
	let reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
	let ours = Implementation::EXACT
		.iter()
		.map(|&implementation| (implementation, implementation.decoder(&config).unwrap()))
		.collect();
	(reference, ours)
}

/// Random packets switch among modes and exercise codewords no encoder writes, such as invalid integers,
/// truncated frames, and extreme energies, with occasional losses between them. Both kodecs-opus
/// tiers decode them with C's output and final range, or fail alike.
#[test]
fn random_packets_match_libopus() {
	let mut rng = 0x2545_f491_4f6c_dd1du64;
	let mut next = move || {
		rng ^= rng << 13;
		rng ^= rng >> 7;
		rng ^= rng << 17;
		rng
	};
	let mut failures = Vec::new();
	for sample_rate in [48_000, 24_000, 16_000, 12_000, 8_000] {
		for channels in [1u8, 2] {
			let (mut reference, mut ours) = decoders(sample_rate, channels);
			let channels = usize::from(channels);
			let mut expected_pcm = vec![0.0f32; kodecs_opus_harness::MAX_FRAME * channels];
			let mut actual_pcm = expected_pcm.clone();
			let mut last = 0;
			for index in 0..2000 {
				let roll = next();
				let packet: Vec<u8> = if roll.is_multiple_of(10) {
					Vec::new()
				} else {
					// Any Opus config, channel count, and frame count code,
					// mostly short but sometimes up to the largest frame.
					let toc = (roll >> 8) as u8;
					let len = (roll >> 24) as usize % if roll >> 40 & 7 == 0 { 1276 } else { 200 };
					std::iter::once(toc).chain((0..len).map(|_| next() as u8)).collect()
				};
				let room = if packet.is_empty() {
					if last > 0 && roll & 2 != 0 {
						// A loss can span a different duration than the previous packet.
						(1 + (roll >> 32) as usize % 48) * sample_rate as usize / 400
					} else {
						last
					}
				} else {
					kodecs_opus_harness::MAX_FRAME
				};
				if packet.is_empty() && room == 0 {
					continue;
				}
				let expected = reference.decode(&packet, &mut expected_pcm[..room * channels]);
				if let Ok(samples) = expected
					&& !packet.is_empty()
				{
					last = samples;
				}
				let mut diverged = false;
				for (implementation, decoder) in &mut ours {
					let actual = decoder.decode(&packet, &mut actual_pcm[..room * channels]);
					let same = match (expected, actual) {
						(Ok(e), Ok(a)) => {
							e == a
								&& Diff::new(&expected_pcm[..e * channels], &actual_pcm[..a * channels]).exact()
								&& reference.final_range() == decoder.final_range()
						}
						(e, a) => e == a,
					};
					if !same {
						failures.push(format!(
							"{sample_rate} Hz {channels}ch {implementation} packet {index} ({packet:02x?}): {expected:?} vs {actual:?}"
						));
						diverged = true;
					}
				}
				if diverged {
					break;
				}
			}
		}
	}
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}

/// Hybrid packets whose redundancy size overruns them, which random packets reach only about
/// once in 4096: libopus conceals the CELT layer and reports a final range of 0.
#[test]
fn overrunning_redundancy_matches_libopus() {
	let packets: [&[u8]; 3] = [
		&[
			0x60, 0xd6, 0xba, 0xb9, 0x0e, 0xbc, 0x98, 0x40, 0x86, 0x9d, 0xea, 0x26, 0x15, 0x9c, 0xac, 0x6f, 0x0a, 0x34,
			0xcd, 0x84, 0xa9, 0x3c, 0x3f, 0x1a, 0xcf, 0x9c, 0x8c, 0x09, 0xd9, 0x45, 0x73, 0x60, 0x41, 0xa8, 0x9a, 0x1a,
			0xb8, 0x7f, 0x54,
		],
		&[
			0x60, 0x2b, 0x00, 0xed, 0x24, 0xff, 0x32, 0xca, 0x8e, 0x08, 0xaf, 0x1d, 0x44, 0x63, 0xb0, 0xa4, 0xf0, 0x60,
			0xc1, 0x49, 0x77, 0x19, 0x9f, 0x10, 0xeb, 0x82, 0x67, 0x2a, 0x9e, 0x95, 0x62, 0x9e, 0x77, 0x8d, 0x0a, 0xb1,
			0xd8, 0x32, 0x16, 0xe1, 0x16, 0x61, 0x0b, 0x01, 0x64, 0x1e, 0x4e, 0xef, 0xd6, 0x50, 0x2e, 0xb3, 0x39, 0xe5,
		],
		&[
			0x68, 0x0e, 0x7a, 0x4b, 0xb5, 0xb9, 0x10, 0xdf, 0xf4, 0xa3, 0x60, 0x29, 0x05, 0x7a, 0xac, 0x83, 0xef, 0x50,
			0x57, 0x22, 0xab, 0x3b, 0x67, 0x68, 0x96, 0x65, 0x0b, 0x16, 0x87, 0x48, 0xca, 0x2b, 0x63, 0xbf, 0x1d, 0x4b,
			0x88, 0x9d, 0x94, 0x79, 0x2c, 0xe0, 0xde, 0x6e, 0xe2, 0x43, 0x8e, 0xb0, 0x9b, 0x36, 0x48, 0xde,
		],
	];
	let mut failures = Vec::new();
	let mut pcm = vec![0.0f32; kodecs_opus_harness::MAX_FRAME];
	for (index, packet) in packets.iter().enumerate() {
		let (mut reference, ours) = decoders(48_000, 1);
		reference.decode(packet, &mut pcm).unwrap();
		let expected = reference.final_range().unwrap();
		for (implementation, mut decoder) in ours {
			decoder.decode(packet, &mut pcm).unwrap();
			let actual = decoder.final_range().unwrap();
			if actual != expected {
				failures.push(format!("packet {index} {implementation}: {actual:#x} vs {expected:#x}"));
			}
		}
	}
	assert!(failures.is_empty(), "final ranges differ:\n{}", failures.join("\n"));
}
