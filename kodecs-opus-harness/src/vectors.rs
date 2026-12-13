//! RFC 8251's decoder test vectors, checked with `opus_compare` as libopus's
//! `tests/run_vectors.sh` does.
//!
//! `just fetch` unpacks the vectors, and the build script builds C libopus 1.6.1's
//! `opus_compare`.

use std::path::Path;
use std::process::Command;

use crate::{Decode, DecoderConfig, Error, Implementation, MAX_FRAME, Mapping};

/// The vectors, `testvector01` through `testvector12`.
pub const COUNT: usize = 12;

/// Where `just fetch` unpacks the vectors.
const VECTORS: &str = env!("OPUS_TESTVECTORS");

/// One packet of a vector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
	/// Empty for a loss.
	pub data: Vec<u8>,
	/// The encoder's final range after it, which the decoder's must match.
	pub final_range: u32,
}

/// The packets of vector `number` (1 to 12).
///
/// The `.bit` format is `opus_demo`'s: each packet is a big-endian length and the encoder's
/// final range, then the packet itself.
pub fn packets(number: usize) -> Vec<Packet> {
	let path = Path::new(VECTORS).join(format!("testvector{number:02}.bit"));
	let bytes =
		std::fs::read(&path).unwrap_or_else(|err| panic!("reading {}: {err}; run `just fetch`", path.display()));
	let mut rest = bytes.as_slice();
	let mut packets = Vec::new();
	while !rest.is_empty() {
		let (header, body) = rest.split_at(8);
		let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
		let final_range = u32::from_be_bytes(header[4..].try_into().unwrap());
		let (packet, tail) = body.split_at(len);
		packets.push(Packet {
			data: packet.to_vec(),
			final_range,
		});
		rest = tail;
	}
	packets
}

/// A decode of a vector.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
	/// Interleaved float output.
	pub pcm: Vec<f32>,
	/// The indices of packets whose decoder final range differs from the one recorded, checked
	/// as `opus_demo` does after a received packet where the encoder's is not 0, and on the first.
	pub range_mismatches: Vec<usize>,
}

/// Decode vector `number` to `channels` (1 or 2) at 48 kHz through `implementation`, the
/// way `opus_demo -d 48000 <channels>` does, as float, checking each packet's final range as
/// it does; [`to_i16`] converts the output to what `opus_demo` writes.
pub fn decode(implementation: Implementation, number: usize, channels: u8) -> Result<Decoded, Error> {
	let config = DecoderConfig {
		sample_rate: 48_000,
		mapping: Mapping::family0(channels)?,
		gain: 0,
	};
	let mut decoder = implementation.decoder(&config)?;
	decode_with(decoder.as_mut(), channels.into(), &packets(number))
}

/// Decode `packets` to float, concealing each empty one with the last packet's duration as
/// `opus_demo` does.
pub fn decode_with(decoder: &mut dyn Decode, channels: usize, packets: &[Packet]) -> Result<Decoded, Error> {
	let mut decoded = Decoded {
		pcm: Vec::new(),
		range_mismatches: Vec::new(),
	};
	let mut pcm = vec![0.0; MAX_FRAME * channels];
	let mut last = MAX_FRAME;
	// Each packet after a loss goes unchecked, as in opus_demo, which also skips the first; every
	// vector starts with a received packet, so this checks it.
	let mut lost_prev = false;
	for (index, packet) in packets.iter().enumerate() {
		let lost = packet.data.is_empty();
		let room = if lost { last } else { MAX_FRAME };
		let samples = decoder.decode(&packet.data, &mut pcm[..room * channels])?;
		if !lost {
			last = samples;
		}
		if packet.final_range != 0 && !lost && !lost_prev && decoder.final_range()? != packet.final_range {
			decoded.range_mismatches.push(index);
		}
		lost_prev = lost;
		decoded.pcm.extend_from_slice(&pcm[..samples * channels]);
	}
	Ok(decoded)
}

/// Convert float output to 16 bits with libopus's `FLOAT2INT16`: scale, clamp, and round
/// to nearest even.
///
/// `opus_demo` decodes through `opus_decode`, which soft clips before converting; this
/// clamps instead, so samples past full scale can differ. `opus_compare` tolerates far more
/// than that.
pub fn to_i16(pcm: &[f32]) -> Vec<i16> {
	pcm.iter()
		.map(|sample| (sample * 32768.0).clamp(-32768.0, 32767.0).round_ties_even() as i16)
		.collect()
}

/// The verdict of `opus_compare` on a decode of vector `number`.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
	/// Whether it compares favorably to either reference decode.
	pub pass: bool,
	/// `opus_compare`'s quality, in percent, against the better reference of those run.
	pub quality: Option<f64>,
}

/// Run `opus_compare` on `pcm`, a decode of vector `number` to `channels`, against the
/// vector's references, passing if either does (as `run_vectors.sh` does). `scratch` is a
/// directory for the decode's file.
///
/// This checks PCM only; [`decode`] checks the final ranges the `.bit` files also carry.
///
/// Each comparison takes seconds, so the reference made at the same channel count goes
/// first, and unless `best` asks for the better quality of both, the other runs only if
/// it fails.
pub fn compare(number: usize, channels: u8, pcm: &[i16], scratch: &Path, best: bool) -> Verdict {
	let decoded = scratch.join(format!("testvector{number:02}-{channels}.sw"));
	let bytes: Vec<u8> = pcm.iter().flat_map(|sample| sample.to_le_bytes()).collect();
	std::fs::write(&decoded, bytes).unwrap_or_else(|err| panic!("writing {}: {err}", decoded.display()));

	let mut verdict = Verdict {
		pass: false,
		quality: None,
	};
	let suffixes = if channels == 1 { ["m", ""] } else { ["", "m"] };
	for suffix in suffixes {
		let reference = Path::new(VECTORS).join(format!("testvector{number:02}{suffix}.dec"));
		let mut command = Command::new(env!("OPUS_COMPARE"));
		if channels == 2 {
			command.arg("-s");
		}
		let output = command
			.args(["-r", "48000"])
			.arg(&reference)
			.arg(&decoded)
			.output()
			.unwrap_or_else(|err| panic!("running opus_compare: {err}"));
		let stderr = String::from_utf8_lossy(&output.stderr);
		let quality = stderr.lines().find_map(|line| {
			let rest = line.strip_prefix("Opus quality metric: ")?;
			rest.split(' ').next()?.parse::<f64>().ok()
		});
		verdict.pass |= output.status.success();
		if let Some(quality) = quality {
			verdict.quality = Some(verdict.quality.map_or(quality, |best: f64| best.max(quality)));
		}
		if verdict.pass && !best {
			break;
		}
	}
	std::fs::remove_file(&decoded).ok();
	verdict
}
