//! The decoder fuzz target body, enabled by the `fuzz` feature, and its seeds.
//!
//! The target decodes a sequence of hostile packets through kodecs-opus and C libopus 1.6.1,
//! the release it ports, and asserts the two agree on every result and final range, and on
//! the output by kodecs-opus's oracle: every sample's bits while it is exact. It lives here rather than in `fuzz/fuzz_targets/` so `just test` replays the
//! committed regressions on stable. See `fuzz/README.md` for the workflow.

use crate::stream::SPECS;
use crate::{DecoderConfig, Diff, Implementation, MAX_FRAME, Mapping, Oracle, Version};

/// The tier the target decodes through: the one that ships.
const IMPLEMENTATION: Implementation = Implementation::KodecsOpus;

/// One fuzz target body.
pub type Target = fn(&[u8]);

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("opus_decode", decode)];

/// The layouts the first input byte picks from: moq-audio's family 0 and 1 (5.1 and 7.1)
/// mappings, plus one with a silent channel and a stream mapped twice.
fn mapping(selector: u8) -> Mapping {
	match selector % 6 {
		0 => Mapping::family0(1).unwrap(),
		1 => Mapping::family0(2).unwrap(),
		// Family 1 5.1, as libopus's surround encoder lays it out.
		2 => Mapping {
			streams: 4,
			coupled: 2,
			table: vec![0, 4, 1, 2, 3, 5],
		},
		// Two mono streams.
		3 => Mapping {
			streams: 2,
			coupled: 0,
			table: vec![0, 1],
		},
		4 => Mapping {
			streams: 1,
			coupled: 1,
			table: vec![1, 255, 0, 1],
		},
		// Family 1 7.1.
		_ => Mapping {
			streams: 5,
			coupled: 3,
			table: vec![0, 6, 1, 2, 3, 4, 5, 7],
		},
	}
}

/// Decode the packets `data` holds through kodecs-opus and C libopus 1.6.1, and panic if
/// they disagree.
///
/// The first byte picks the layout, output rate, and gain; then each packet is a
/// little-endian 16-bit length and that many bytes, a zero length being a loss, concealed
/// with the last packet's duration as moq-audio does.
pub fn decode(data: &[u8]) {
	let Some((&selector, mut rest)) = data.split_first() else {
		return;
	};
	let config = DecoderConfig {
		sample_rate: [48_000, 24_000, 16_000, 12_000, 8_000][usize::from(selector >> 5) % 5],
		mapping: mapping(selector),
		gain: [0, -256, 1536, i16::MIN][usize::from(selector >> 3) % 4],
	};
	let channels = config.mapping.table.len();
	let mut ours = IMPLEMENTATION.decoder(&config).unwrap();
	let exact = IMPLEMENTATION.oracle() == Oracle::Exact;
	// A close tier's rounding compounds over packets, so its output is checked as a whole, by
	// running energies that keep memory flat however many packets the input holds.
	let (mut signal, mut noise) = (0.0f64, 0.0f64);
	let mut theirs = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
	let mut ours_pcm = vec![0.0; MAX_FRAME * channels];
	let mut theirs_pcm = vec![0.0; MAX_FRAME * channels];
	let mut last = None;
	let mut index = 0;
	while let Some((len, tail)) = rest.split_first_chunk::<2>() {
		let len = usize::from(u16::from_le_bytes(*len));
		let (packet, tail) = tail.split_at(len.min(tail.len()));
		rest = tail;
		let room = if packet.is_empty() {
			let Some(last) = last else {
				index += 1;
				continue;
			};
			last
		} else {
			MAX_FRAME
		};
		let ours_result = ours.decode(packet, &mut ours_pcm[..room * channels]);
		let theirs_result = theirs.decode(packet, &mut theirs_pcm[..room * channels]);
		assert_eq!(ours_result, theirs_result, "packet {index} decoded differently");
		if let Ok(samples) = ours_result {
			assert_eq!(
				ours.final_range(),
				theirs.final_range(),
				"packet {index}'s final range differs"
			);
			let len = samples * channels;
			let (ours_pcm, theirs_pcm) = (&ours_pcm[..len], &theirs_pcm[..len]);
			if exact {
				let diff = Diff::new(theirs_pcm, ours_pcm);
				assert!(diff.exact(), "packet {index}'s output differs: {diff}");
			} else {
				for (&t, &o) in theirs_pcm.iter().zip(ours_pcm) {
					signal += f64::from(t).powi(2);
					noise += (f64::from(t) - f64::from(o)).powi(2);
				}
			}
			if !packet.is_empty() {
				last = Some(samples);
			}
		}
		index += 1;
	}
	if noise > 0.0 {
		let snr = 10.0 * (signal / noise).log10();
		assert!(snr >= Oracle::MIN_CONCEALED_SNR, "output strays: SNR {snr:.1} dB");
	}
}

/// Seeds for each target, keyed by name: up to 64 packets of every reference stream from 1.6 s
/// on, framed as the target reads it, with isolated losses. Where the window ends depends on
/// the stream's packet duration and length; for the speech streams it reaches past the silence
/// at 2 s, where DTX streams switch to comfort noise.
pub fn seeds() -> Vec<(&'static str, String, Vec<u8>)> {
	let mut seeds = Vec::new();
	for spec in SPECS {
		let stream = spec.reference();
		let selector = (0..6)
			.find(|&selector| mapping(selector) == stream.mapping)
			.unwrap_or_else(|| panic!("no fuzz layout decodes {spec}"));
		let mut data = vec![selector];
		let start = stream.packets.len() * 16 / (spec.seconds * 10);
		for (index, packet) in stream.packets.iter().skip(start).take(64).enumerate() {
			let packet: &[u8] = if index % 9 == 4 { &[] } else { packet };
			data.extend_from_slice(&(packet.len() as u16).to_le_bytes());
			data.extend_from_slice(packet);
		}
		seeds.push(("opus_decode", spec.name.to_string(), data));
	}
	seeds
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every committed regression and seed still decodes alike.
	#[test]
	fn regressions() {
		let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("fuzz/regressions");
		for (name, target) in TARGETS {
			let Ok(entries) = std::fs::read_dir(root.join(name)) else {
				continue;
			};
			for entry in entries {
				let path = entry.unwrap().path();
				target(&std::fs::read(&path).unwrap());
			}
		}
	}

	#[test]
	fn seeds_decode_alike() {
		for (name, _, data) in seeds() {
			let target = TARGETS.iter().find(|(target, _)| *target == name).unwrap().1;
			target(&data);
		}
	}
}
