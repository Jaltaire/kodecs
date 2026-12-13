//! kodecs-opus's departure from C libopus 1.6.1 for non-finite frame energy, and the inputs
//! around it that still match 1.6.1 bit for bit.
//!
//! 1.6.1 folds each active frame's mean energy into a decaying peak that later frames' energy
//! is compared against to detect activity. A frame whose energy is not finite, from infinite
//! samples or from finite ones whose squares overflow, leaves that peak infinite, so every frame
//! after it that analysis does not already call active counts as inactive until a reset.
//! kodecs-opus leaves such a frame out of the peak. (A NaN sample makes a frame read as digital
//! silence, which never reaches the peak in either.)

use kodecs_opus_harness::stream::{Mode, SPECS, Spec};
use kodecs_opus_harness::{Implementation, Version};

/// Samples whose frame energy is not finite.
const NON_FINITE: [f32; 3] = [f32::INFINITY, f32::NEG_INFINITY, f32::MAX];

/// The packets `implementation` encodes from `spec`'s input after `edit` changes each frame,
/// given its index, with each packet's final range.
fn encode(spec: &Spec, implementation: Implementation, edit: impl Fn(usize, &mut [f32])) -> Vec<(Vec<u8>, u32)> {
	let channels = usize::from(spec.encoder.channels);
	let mut encoder = implementation.encoder(&spec.encoder).unwrap();
	let mut packet = vec![0; 1275 * 6 * channels];
	spec.pcm()
		.chunks_exact(spec.frame * channels)
		.enumerate()
		.map(|(index, input)| {
			let mut input = input.to_vec();
			edit(index, &mut input);
			let len = encoder.encode(&input, &mut packet).unwrap();
			(packet[..len].to_vec(), encoder.final_range().unwrap())
		})
		.collect()
}

/// Which packets are DTX, as a string of `.` (DTX) and `#` (coded).
fn dtx(packets: &[(Vec<u8>, u32)]) -> String {
	packets
		.iter()
		.map(|(packet, _)| if packet.len() <= 2 { '.' } else { '#' })
		.collect()
}

/// Quiet speech, which analysis never calls active, so only the energy peak decides activity.
/// After one non-finite frame, 1.6.1 goes to DTX for good, where kodecs-opus keeps the DTX
/// pattern it has without that frame, on both tiers: the frame itself may move a DTX run's edge
/// by a packet, but no more.
#[test]
fn non_finite_energy_does_not_latch_dtx() {
	let mut failures = Vec::new();
	for spec in SPECS.iter().filter(|spec| spec.encoder.dtx) {
		let quiet = |_: usize, input: &mut [f32]| input.iter_mut().for_each(|x| *x *= 1e-3);
		let clean = dtx(&encode(spec, Implementation::Libopus(Version::V1_6_1), quiet));
		for bad in NON_FINITE {
			for at in [0, 50] {
				let edit = |index: usize, input: &mut [f32]| {
					quiet(index, input);
					if index == at {
						input.fill(bad);
					}
				};
				let label = format!("{spec} with {bad} at frame {at}");
				let reference = dtx(&encode(spec, Implementation::Libopus(Version::V1_6_1), edit));
				// The latch is what this checks: if 1.6.1 stops latching, this no longer reaches it.
				if reference.matches('#').count() * 2 > clean.matches('#').count() {
					failures.push(format!("{label}: C libopus 1.6.1 no longer latches\n{reference}"));
				}
				for &implementation in Implementation::EXACT {
					let ours = dtx(&encode(spec, implementation, edit));
					let moved = ours.chars().zip(clean.chars()).filter(|(a, b)| a != b).count();
					if moved > 4 {
						failures.push(format!("{label}: {implementation} latched\n{clean}\n{ours}"));
					}
				}
			}
		}
	}
	assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The energy peak decides nothing in CELT-only streams without DTX, so frames of non-finite
/// energy there encode as 1.6.1's do.
#[test]
fn non_finite_frames_match_libopus_in_celt() {
	let mut failures = Vec::new();
	let specs = SPECS
		.iter()
		.filter(|spec| spec.mode == Mode::Celt && !spec.encoder.dtx && spec.encoder.channels <= 2);
	for spec in specs {
		for bad in NON_FINITE {
			let edit = |index: usize, input: &mut [f32]| {
				if index % 20 == 5 {
					input.fill(bad);
				}
			};
			let expected = encode(spec, Implementation::Libopus(Version::V1_6_1), edit);
			for &implementation in Implementation::EXACT {
				let actual = encode(spec, implementation, edit);
				if let Some(index) = (0..expected.len()).find(|&i| expected[i] != actual[i]) {
					failures.push(format!("{spec} with {bad}: {implementation} packet {index} differs"));
				}
			}
		}
	}
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}

/// Negative zero and subnormal input, all finite, encode as 1.6.1's do in every mode.
#[test]
fn negative_zero_and_subnormals_match_libopus() {
	let mut failures = Vec::new();
	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let edit = |index: usize, input: &mut [f32]| match index % 16 {
			3 | 4 => input.fill(-0.0),
			// Every sample subnormal, or zero.
			9 | 10 => input.iter_mut().for_each(|x| *x *= f32::MIN_POSITIVE),
			// Subnormals mixed into the signal.
			12 => input.iter_mut().step_by(3).for_each(|x| *x = -f32::MIN_POSITIVE / 7.0),
			_ => {}
		};
		let expected = encode(spec, Implementation::Libopus(Version::V1_6_1), edit);
		for &implementation in Implementation::EXACT {
			let actual = encode(spec, implementation, edit);
			if let Some(index) = (0..expected.len()).find(|&i| expected[i] != actual[i]) {
				failures.push(format!("{spec}: {implementation} packet {index} differs"));
			}
		}
	}
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}
