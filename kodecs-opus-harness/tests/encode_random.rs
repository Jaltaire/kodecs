//! Differential checks of random encoder settings and inputs against C libopus 1.6.1.

use kodecs_opus_harness::stream::{Mode, Source, Spec};
use kodecs_opus_harness::{Application, Encode, EncoderConfig, Implementation, Signal, Version};

/// Random rates, frame sizes, bitrates, tunings, packet buffers, gains, and resets encode into
/// the same packets with the same final ranges on both kodecs-opus tiers, or fail alike. They
/// reach what moq-audio's settings rarely do: mode and bandwidth switches with their redundant
/// frames, every frame duration, packets too small for a frame, and silent, clipping, and
/// non-finite input.
#[test]
fn random_settings_match_libopus() {
	let mut rng = 0x9e37_79b9_7f4a_7c15u64;
	let mut next = move || {
		rng ^= rng << 13;
		rng ^= rng >> 7;
		rng ^= rng << 17;
		rng
	};
	let mut failures = Vec::new();
	for case in 0..120 {
		let sample_rate = [8_000, 12_000, 16_000, 24_000, 48_000][next() as usize % 5];
		let channels = 1 + (next() % 2) as u8;
		let config = EncoderConfig {
			sample_rate,
			channels,
			application: [Application::Voip, Application::Audio][next() as usize % 2],
			signal: [Signal::Auto, Signal::Voice, Signal::Music][next() as usize % 3],
			dtx: next().is_multiple_of(2),
			bitrate: [
				500, 6_000, 10_000, 16_000, 24_000, 32_000, 48_000, 64_000, 128_000, 300_000,
			][next() as usize % 10],
		};
		// 2.5, 5, 10, 20, 40, 60, 80, 100, or 120 ms.
		let frame = [1, 2, 4, 8, 16, 24, 32, 40, 48][next() as usize % 9] * sample_rate as usize / 400;
		let spec = Spec {
			name: "random",
			encoder: config,
			frame,
			source: [Source::Speech, Source::Music][next() as usize % 2],
			seconds: 2,
			mode: Mode::Celt,
		};
		let label = format!("case {case}: {config:?}, {frame} samples, {:?}", spec.source);
		let mut reference = Implementation::Libopus(Version::V1_6_1)
			.libopus()
			.unwrap()
			.encoder(&config)
			.unwrap();
		let mut ours: Vec<_> = Implementation::EXACT
			.iter()
			.map(|&implementation| (implementation, implementation.encoder(&config).unwrap()))
			.collect();

		let channels = usize::from(channels);
		for (index, input) in spec.pcm().chunks_exact(frame * channels).enumerate() {
			let roll = next();
			let mut input = input.to_vec();
			match roll % 32 {
				0 => input.fill(0.0),
				1 => input.iter_mut().for_each(|x| *x *= 1e-6),
				2 => input.iter_mut().for_each(|x| *x *= 8.0),
				3 => input[0] = f32::NAN,
				_ => {}
			}
			if roll >> 8 & 31 == 0 {
				reference.reset().unwrap();
				for (_, encoder) in &mut ours {
					encoder.reset().unwrap();
				}
			}
			// Mostly room for anything, sometimes too little for a frame.
			let room = match roll >> 16 & 15 {
				0 => 1 + (roll >> 24) as usize % 4,
				1 => 5 + (roll >> 24) as usize % 60,
				_ => 1275 * 6,
			};
			let (mut expected, mut actual) = (vec![0; room], vec![0; room]);
			// libopus 1.6.1 forces mono for good after a delayed stereo to mono switch, a
			// divergence kodecs-opus keeps (tests/encode_mono_latch.rs); undo it so every packet
			// still compares. The other (tests/encode_energy_latch.rs) needs infinite input,
			// which this never feeds.
			reference.unforce_channels().unwrap();
			let e = reference.encode(&input, &mut expected);
			let mut diverged = false;
			for (implementation, encoder) in &mut ours {
				let a = encoder.encode(&input, &mut actual);
				let same = match (e, a) {
					(Ok(e), Ok(a)) => expected[..e] == actual[..a] && reference.final_range() == encoder.final_range(),
					(e, a) => e == a,
				};
				if !same {
					failures.push(format!(
						"{label} {implementation}: packet {index} with {room} bytes: {e:?} {:02x?} vs {a:?} {:02x?}",
						&expected[..e.unwrap_or(0).min(16)],
						&actual[..a.unwrap_or(0).min(16)],
					));
					diverged = true;
				}
			}
			if diverged {
				break;
			}
		}
	}
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}
