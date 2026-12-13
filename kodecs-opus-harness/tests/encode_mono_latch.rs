//! One of kodecs-opus's two intentional divergences from C libopus 1.6.1: a multi-frame packet
//! that delays a stereo to mono switch no longer latches the encoder to mono for good.

use kodecs_opus_harness::stream::{Mode, Source, Spec};
use kodecs_opus_harness::{Application, EncoderConfig, Implementation, Signal, Version};

/// Whether `packet`'s TOC byte codes stereo.
fn stereo(packet: &[u8]) -> bool {
	packet[0] & 0x4 != 0
}

/// A stereo stream whose bitrate drops into mono and recovers, coded as multi-frame packets
/// (40 ms hybrid, 120 ms SILK), matches C libopus 1.6.1 packet for packet until the bitrate
/// recovers, then codes stereo again where 1.6.1 stays mono, with or without a reset.
#[test]
fn multi_frame_packets_recover_stereo() {
	// 40 ms frames code hybrid as two 20 ms frames; 120 ms frames code SILK as two 60 ms ones.
	// The high bitrate codes stereo hybrid: from CELT, libopus switches to mono at once.
	let cases = [(1920, 32_000, 14_000, Mode::Hybrid), (5760, 32_000, 10_000, Mode::Silk)];
	for (frame, high, low, low_mode) in cases {
		for reset in [false, true] {
			// Only exact tiers match 1.6.1 packet for packet up to the latch.
			for &implementation in Implementation::EXACT {
				let label = format!("{implementation} {frame} samples, reset {reset}");
				let config = EncoderConfig {
					sample_rate: 48_000,
					channels: 2,
					application: Application::Voip,
					signal: Signal::Voice,
					dtx: false,
					bitrate: high,
				};
				let spec = Spec {
					name: "mono-latch",
					encoder: config,
					frame,
					source: Source::Music,
					seconds: 6,
					mode: low_mode,
				};
				let mut reference = Implementation::Libopus(Version::V1_6_1).encoder(&config).unwrap();
				let mut ours = implementation.encoder(&config).unwrap();

				let pcm = spec.pcm();
				let packets = pcm.len() / (frame * 2);
				let (drop, recover) = (packets / 3, 2 * packets / 3);
				let mut diverged = None;
				let mut low_modes = Vec::new();
				let (mut ours_recovered, mut reference_recovered) = (false, false);
				for (index, input) in pcm.chunks_exact(frame * 2).enumerate() {
					if index == drop {
						reference.set_bitrate(low).unwrap();
						ours.set_bitrate(low).unwrap();
					}
					if index == recover {
						reference.set_bitrate(high).unwrap();
						ours.set_bitrate(high).unwrap();
						if reset {
							reference.reset().unwrap();
							ours.reset().unwrap();
						}
					}
					let (mut expected, mut actual) = (vec![0; 1275 * 6], vec![0; 1275 * 6]);
					let e = reference.encode(input, &mut expected).unwrap();
					let a = ours.encode(input, &mut actual).unwrap();
					let (expected, actual) = (&expected[..e], &actual[..a]);
					if diverged.is_none() && expected != actual {
						diverged = Some(index);
					}
					if index == drop - 1 {
						assert!(stereo(expected), "{label}: stereo before the drop");
					}
					if (drop..recover).contains(&index) {
						low_modes.push(Mode::of(expected).unwrap());
					}
					if index == recover - 1 {
						assert!(
							!stereo(expected) && !stereo(actual),
							"{label}: mono before the recovery"
						);
					}
					if index >= recover {
						ours_recovered |= stereo(actual);
						reference_recovered |= stereo(expected);
					}
				}
				assert!(
					low_modes.contains(&low_mode),
					"{label}: never coded {low_mode:?} at the low bitrate"
				);
				// The latch is what this checks: if 1.6.1 recovers, the scenario no longer reaches it.
				assert!(!reference_recovered, "{label}: C libopus 1.6.1 recovered stereo");
				assert!(ours_recovered, "{label}: kodecs-opus stayed mono");
				// Holds only while the bitrates stay below where 1.6.1's frozen stereo width changes its
				// mode choice; past that, mono packets after the latch can differ too.
				assert_eq!(diverged, Some(recover), "{label}: diverged before the recovery");
			}
		}
	}
}
