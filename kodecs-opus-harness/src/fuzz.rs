//! The fuzz target bodies, enabled by the `fuzz` feature, and their seeds.
//!
//! Each target drives kodecs-opus and C libopus 1.6.1, the release it ports, through the same
//! calls and asserts the two agree on every result and final range, on decoded output by
//! kodecs-opus's oracle (every sample's bits while it is exact), and on every packet byte.
//! kodecs-opus runs as the CPU allows, so on x86-64 the fuzzer reaches its AVX2 kernels. The
//! bodies live here rather than in
//! `fuzz/fuzz_targets/` so `just test` replays the committed regressions on stable. See
//! `fuzz/README.md` for the workflow, and [`decode`] and [`encode`] for their input formats.

use std::fmt::Debug;
use std::sync::OnceLock;

use crate::stream::{Mode, SPECS, Source, Spec};
use crate::{
	Application, DecoderConfig, Diff, Encode, EncoderConfig, Implementation, MAX_FRAME, Mapping, Oracle, Signal,
	Version, libopus,
};

/// The tier the targets drive: the one that ships.
const IMPLEMENTATION: Implementation = Implementation::KodecsOpus;

/// One fuzz target body.
pub type Target = fn(&[u8]);

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("opus_decode", decode), ("opus_encode", encode)];

/// The rates Opus codes, which a setup byte picks from.
const RATES: [u32; 5] = [48_000, 24_000, 16_000, 12_000, 8_000];

/// How many layouts [`mapping`] picks from.
const LAYOUTS: u8 = 8;

/// The output gains a decoder starts with, in Q7.8 dB, the extremes included.
const GAINS: [i16; 5] = [0, -256, 1536, i16::MIN, i16::MAX];

/// The fuzzer's input, consumed from the front.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
	fn byte(&mut self) -> Option<u8> {
		let (&byte, rest) = self.0.split_first()?;
		self.0 = rest;
		Some(byte)
	}

	/// Up to `len` bytes, fewer at the input's end.
	fn bytes(&mut self, len: usize) -> &'a [u8] {
		let (head, tail) = self.0.split_at(len.min(self.0.len()));
		self.0 = tail;
		head
	}
}

/// The layouts a selector byte picks from: moq-audio's family 0 and 1 (5.1 and 7.1) mappings,
/// and others multistream allows: a silent channel and a stream mapped twice, and 8 channels as
/// 8 mono streams or as 4 stereo ones, permuted around a silent channel.
fn mapping(selector: u8) -> Mapping {
	match selector % LAYOUTS {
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
		5 => Mapping {
			streams: 5,
			coupled: 3,
			table: vec![0, 6, 1, 2, 3, 4, 5, 7],
		},
		6 => Mapping {
			streams: 8,
			coupled: 0,
			table: (0..8).collect(),
		},
		_ => Mapping {
			streams: 4,
			coupled: 4,
			table: vec![7, 6, 255, 4, 3, 2, 1, 0],
		},
	}
}

/// Samples per channel a room byte gives a decode: 0 for `default`, then 1 to 96 times 2.5 ms
/// (to 240 ms, past the 120 ms limit), then 1 to 159 samples, mostly no multiple of 2.5 ms.
fn room(byte: u8, sample_rate: u32, default: usize) -> usize {
	match byte {
		0 => default,
		1..=96 => usize::from(byte) * sample_rate as usize / 400,
		_ => usize::from(byte - 96),
	}
}

/// The byte `room` reads as `samples`, when one does.
fn room_byte(samples: usize, sample_rate: u32) -> u8 {
	let unit = sample_rate as usize / 400;
	assert!(
		samples.is_multiple_of(unit),
		"{samples} samples are no multiple of 2.5 ms"
	);
	u8::try_from(samples / unit)
		.ok()
		.filter(|units| (1..=96).contains(units))
		.unwrap_or_else(|| panic!("no room byte spans {samples} samples"))
}

/// Decode what `data` asks through kodecs-opus and C libopus 1.6.1, and panic if they
/// disagree on a result or final range, or on output by kodecs-opus's oracle.
///
/// The first byte picks the layout and the second the output rate (low 3 bits) and starting
/// gain (high 4). Each record after them starts with an op byte, by its value mod 8:
///
/// - 0: reset.
/// - 1: set the gain to the next two bytes, a little-endian `i16`.
/// - 2: a lost packet, concealing as many samples as the next byte's `room` gives, or the last
///   packet's duration for 0 (20 ms before any packet).
/// - 3 to 7: a packet, decoded into as many samples as the next byte's `room` gives, or 120 ms
///   for 0, then a little-endian 16-bit length and that many bytes.
pub fn decode(data: &[u8]) {
	let mut input = Input(data);
	let (Some(layout), Some(setup)) = (input.byte(), input.byte()) else {
		return;
	};
	let config = DecoderConfig {
		sample_rate: RATES[usize::from(setup & 7) % RATES.len()],
		mapping: mapping(layout),
		gain: GAINS[usize::from(setup >> 4) % GAINS.len()],
	};
	let rate = config.sample_rate;
	let channels = config.mapping.table.len();
	let mut ours = IMPLEMENTATION.decoder(&config).unwrap();
	let exact = IMPLEMENTATION.oracle() == Oracle::Exact;
	// A close tier's rounding compounds over packets, so its output is checked as a whole, by
	// running energies that keep memory flat however many packets the input holds.
	let (mut signal, mut noise) = (0.0f64, 0.0f64);
	let mut theirs = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
	// Room for 240 ms, so a decode can ask for more than the 120 ms either writes.
	let mut ours_pcm = vec![0.0; 2 * MAX_FRAME * channels];
	let mut theirs_pcm = ours_pcm.clone();
	let mut last = None;
	let mut index = 0;
	while let Some(op) = input.byte() {
		match op % 8 {
			0 => assert_eq!(ours.reset(), theirs.reset(), "reset {index} differs"),
			1 => {
				let Some(gain) = input.bytes(2).try_into().ok().map(i16::from_le_bytes) else {
					break;
				};
				assert_eq!(ours.set_gain(gain), theirs.set_gain(gain), "gain {gain} differs");
			}
			kind => {
				let Some(room_byte) = input.byte() else {
					break;
				};
				let (packet, room) = if kind == 2 {
					let default = last.unwrap_or(rate as usize / 50);
					(&[][..], room(room_byte, rate, default))
				} else {
					let Some(len) = input.bytes(2).try_into().ok().map(u16::from_le_bytes) else {
						break;
					};
					(input.bytes(len.into()), room(room_byte, rate, MAX_FRAME))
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
		}
	}
	if noise > 0.0 {
		let snr = 10.0 * (signal / noise).log10();
		assert!(snr >= Oracle::MIN_CONCEALED_SNR, "output strays: SNR {snr:.1} dB");
	}
}

/// Bitrates a byte picks: an edge for the first 12 values, then that many kbit/s.
fn bitrate(byte: u8) -> u32 {
	const EDGES: [u32; 12] = [
		0,
		1,
		499,
		500,
		6_000,
		8_000,
		300_000,
		750_000,
		1_000_000,
		i32::MAX as u32,
		i32::MAX as u32 + 1,
		u32::MAX,
	];
	EDGES.get(usize::from(byte)).copied().unwrap_or(u32::from(byte) * 1_000)
}

/// What an encode op's source byte picks for its input's low 4 bits, below 8.
const SOURCES: [Source; 8] = [
	Source::Speech,
	Source::Music,
	Source::Tone,
	Source::Impulse,
	Source::Noise,
	Source::Dc,
	Source::HardPan,
	Source::PhaseInvert,
];

/// Frame durations in 2.5 ms units: every one Opus codes, then 7.5 ms, nothing, and 122.5 ms,
/// which it doesn't.
const FRAMES: [usize; 12] = [1, 2, 4, 8, 16, 24, 32, 40, 48, 3, 0, 49];

/// Bytes an encode may write: 6 frames of the largest, the most one packet holds.
const MAX_PACKET: usize = 1276 * 6;

/// Seconds of each synthetic source an encode op reads from, looping.
const SYNTHETIC_SECONDS: usize = 3;

/// The synthetic `source` at the rate and channel count `config` has, generated once a process.
fn synthetic(config: &EncoderConfig, rate: usize, source: usize) -> &'static [f32] {
	static CACHE: [OnceLock<Vec<f32>>; RATES.len() * 2 * SOURCES.len()] =
		[const { OnceLock::new() }; RATES.len() * 2 * SOURCES.len()];
	let channel = usize::from(config.channels - 1);
	CACHE[(rate * 2 + channel) * SOURCES.len() + source].get_or_init(|| {
		Spec {
			name: "fuzz",
			encoder: *config,
			frame: 0,
			source: SOURCES[source],
			seconds: SYNTHETIC_SECONDS,
			mode: Mode::Celt,
		}
		.pcm()
	})
}

/// Fill `pcm` with `frame` samples per channel of the input a source byte picks, from sample
/// `at` of synthetic sources. Its low 4 bits pick a `SOURCES` entry, or for 8 on, a count `n`
/// from the next byte and then up to `2 * (n + 1)` bytes of little-endian `i16` samples,
/// repeated. Its high 4 bits scale or overwrite it, finite but for one NaN, so no frame's energy
/// overflows, which 1.6.1 alone latches on (`tests/encode_energy_latch.rs`).
fn fill(pcm: &mut Vec<f32>, input: &mut Input, config: &EncoderConfig, rate: usize, at: usize, frame: usize) -> bool {
	let Some(source) = input.byte() else {
		return false;
	};
	let channels = usize::from(config.channels);
	pcm.clear();
	match usize::from(source & 15) {
		index @ 0..8 => {
			let stream = synthetic(config, rate, index);
			let len = stream.len() / channels;
			let start = at % (len - frame);
			pcm.extend_from_slice(&stream[start * channels..(start + frame) * channels]);
		}
		_ => {
			let Some(count) = input.byte() else {
				return false;
			};
			let raw = input.bytes(2 * (usize::from(count) + 1));
			let samples = raw
				.as_chunks()
				.0
				.iter()
				.map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32768.0);
			pcm.extend(samples.cycle().take(frame * channels));
			pcm.resize(frame * channels, 0.0);
		}
	}
	match source >> 4 {
		8 => pcm.iter_mut().for_each(|x| *x *= 1e-3),
		9 => pcm.iter_mut().for_each(|x| *x *= 1e-6),
		10 => pcm.iter_mut().for_each(|x| *x *= 8.0),
		11 => pcm.iter_mut().for_each(|x| *x *= 1_000.0),
		12 => pcm.fill(0.0),
		13 => pcm.fill(-0.0),
		14 => pcm.iter_mut().for_each(|x| *x *= f32::MIN_POSITIVE),
		15 => {
			if let Some(first) = pcm.first_mut() {
				*first = f32::NAN;
			}
		}
		_ => {}
	}
	true
}

/// Call `f` on both encoders, and panic if they return different results.
fn both<T: PartialEq + Debug>(
	ours: &mut dyn Encode,
	theirs: &mut dyn Encode,
	what: &str,
	op: usize,
	mut f: impl FnMut(&mut dyn Encode) -> T,
) {
	let expected = f(theirs);
	assert_eq!(f(ours), expected, "op {op}: {what} differs");
}

/// Encode what `data` asks through kodecs-opus and C libopus 1.6.1, and panic if they
/// disagree on a result, a packet byte, a final range, or a getter; then decode each packet
/// through both and panic if that fails or disagrees.
///
/// The first byte picks the rate (low 3 bits), channels (bit 3), application (bit 4), DTX (bit
/// 5), and signal (top 2), the second the `bitrate`, and the third how many 20 ms into the
/// synthetic sources input starts. Each record after them starts with an op byte, by its value
/// mod 8:
///
/// - 0: set the `bitrate` the next byte picks.
/// - 1: set the signal the next byte picks.
/// - 2: set DTX to bit 3.
/// - 3: reset.
/// - 4 to 7: encode a frame whose duration bits 3 on pick from `FRAMES`, from the input a
///   source byte picks (`fill`), into as many bytes as the next byte gives: by its low 2
///   bits, 1 to 4 for 0, 5 to 68 for 1, else 7656.
///
/// libopus 1.6.1 forces mono for good after a delayed stereo to mono switch, a divergence
/// kodecs-opus keeps (`tests/encode_mono_latch.rs`), so it is undone before each encode.
pub fn encode(data: &[u8]) {
	let mut input = Input(data);
	let (Some(setup), Some(bitrate_byte), Some(start)) = (input.byte(), input.byte(), input.byte()) else {
		return;
	};
	let rate = usize::from(setup & 7) % RATES.len();
	let config = EncoderConfig {
		sample_rate: RATES[rate],
		channels: 1 + (setup >> 3 & 1),
		application: [Application::Voip, Application::Audio][usize::from(setup >> 4 & 1)],
		signal: [Signal::Auto, Signal::Voice, Signal::Music][usize::from(setup >> 6) % 3],
		dtx: setup >> 5 & 1 == 1,
		bitrate: bitrate(bitrate_byte),
	};
	// Packets are compared byte for byte, which only an exact tier's encodes promise.
	assert_eq!(
		IMPLEMENTATION.oracle(),
		Oracle::Exact,
		"{IMPLEMENTATION} encodes inexactly"
	);
	let library = Implementation::Libopus(Version::V1_6_1).libopus().unwrap();
	let (mut ours, mut theirs): (Box<dyn Encode>, libopus::Encoder) =
		match (IMPLEMENTATION.encoder(&config), library.encoder(&config)) {
			(Ok(ours), Ok(theirs)) => (ours, theirs),
			(ours, theirs) => {
				assert_eq!(ours.err(), theirs.err(), "creating {config:?} differs");
				return;
			}
		};
	let decoder = DecoderConfig {
		sample_rate: config.sample_rate,
		mapping: Mapping::family0(config.channels).unwrap(),
		gain: 0,
	};
	let mut ours_decoder = IMPLEMENTATION.decoder(&decoder).unwrap();
	let mut theirs_decoder = Implementation::Libopus(Version::V1_6_1).decoder(&decoder).unwrap();

	let channels = usize::from(config.channels);
	let unit = config.sample_rate as usize / 400;
	let mut pcm = Vec::new();
	let (mut ours_packet, mut theirs_packet) = (vec![0; MAX_PACKET], vec![0; MAX_PACKET]);
	let mut ours_pcm = vec![0.0; MAX_FRAME * channels];
	let mut theirs_pcm = ours_pcm.clone();
	// Where synthetic input continues from, in samples per channel.
	let mut at = usize::from(start) * config.sample_rate as usize / 50;
	// Four seconds of audio an input at most, so a long one stays well inside libFuzzer's
	// per-input timeout; the seeds encode under three.
	let end = at + 4 * config.sample_rate as usize;
	let mut op = 0;
	while let Some(byte) = input.byte() {
		let (ours, theirs) = (ours.as_mut(), &mut theirs);
		match byte % 8 {
			0 => {
				let Some(choice) = input.byte() else {
					return;
				};
				let bitrate = bitrate(choice);
				both(ours, theirs, "set_bitrate", op, |encoder| encoder.set_bitrate(bitrate));
			}
			1 => {
				let Some(choice) = input.byte() else {
					return;
				};
				let signal = [Signal::Auto, Signal::Voice, Signal::Music][usize::from(choice) % 3];
				both(ours, theirs, "set_signal", op, |encoder| encoder.set_signal(signal));
			}
			2 => {
				let dtx = byte >> 3 & 1 == 1;
				both(ours, theirs, "set_dtx", op, |encoder| encoder.set_dtx(dtx));
			}
			3 => {
				both(ours, theirs, "reset", op, |encoder| encoder.reset());
			}
			_ => {
				let frame = FRAMES[usize::from(byte >> 3) % FRAMES.len()] * unit;
				if at + frame > end {
					return;
				}
				if !fill(&mut pcm, &mut input, &config, rate, at, frame) {
					return;
				}
				let Some(room) = input.byte() else {
					return;
				};
				let room = match room & 3 {
					0 => 1 + usize::from(room >> 2) % 4,
					1 => 5 + usize::from(room >> 2),
					_ => MAX_PACKET,
				};
				at += frame;
				theirs.unforce_channels().unwrap();
				let expected = theirs.encode(&pcm, &mut theirs_packet[..room]);
				let actual = ours.encode(&pcm, &mut ours_packet[..room]);
				assert_eq!(
					actual, expected,
					"op {op}: encoding {frame} samples into {room} bytes differs"
				);
				if let Ok(len) = expected {
					let packet = &theirs_packet[..len];
					assert_eq!(&ours_packet[..len], packet, "op {op}: packets differ");
					both(ours, theirs, "final_range", op, |encoder| encoder.final_range());

					let decoded = theirs_decoder.decode(packet, &mut theirs_pcm);
					assert_eq!(decoded, Ok(frame), "op {op}: C libopus decodes its packet wrong");
					assert_eq!(
						ours_decoder.decode(packet, &mut ours_pcm),
						decoded,
						"op {op}: decoding the packet differs"
					);
					let differs = ours_pcm[..frame * channels]
						.iter()
						.zip(&theirs_pcm[..frame * channels])
						.position(|(a, b)| a.to_bits() != b.to_bits());
					assert_eq!(differs, None, "op {op}: the packet's decoded output differs");
					assert_eq!(
						ours_decoder.final_range(),
						theirs.final_range(),
						"op {op}: the decoder's final range differs from the encoder's"
					);
				}
			}
		}
		both(ours, theirs, "getters", op, |encoder| {
			(encoder.bitrate(), encoder.in_dtx(), encoder.lookahead())
		});
		op += 1;
	}
}

/// An `opus_decode` seed decoding `packets`, each `duration` samples at 48 kHz, on layout
/// `selector`: the first packet lost before any decodes, isolated losses, one packet given too
/// little room, a reset, and gains up to `i16::MAX`.
fn decode_seed<'a>(selector: u8, duration: usize, packets: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
	// 48 kHz, no gain.
	let mut data = vec![selector, 0];
	for (index, packet) in packets.enumerate() {
		match index {
			// Concealed for the packet's duration.
			0 => data.extend_from_slice(&[2, room_byte(duration, 48_000)]),
			_ if index % 9 == 4 => data.extend_from_slice(&[2, 0]),
			_ => {
				match index {
					24 => data.push(0),
					32 => data.extend([1].into_iter().chain(i16::MAX.to_le_bytes())),
					48 => data.extend([1].into_iter().chain((-256i16).to_le_bytes())),
					_ => {}
				}
				// Room for 2.5 ms, too little for all but the shortest packets.
				let room = if index == 16 { 1 } else { 0 };
				data.extend_from_slice(&[3, room]);
				data.extend_from_slice(&u16::try_from(packet.len()).unwrap().to_le_bytes());
				data.extend_from_slice(packet);
			}
		}
	}
	data
}

/// `packet`, one frame (code 0), self-delimited (RFC 6716 Appendix B) so another stream can
/// follow it in a multistream packet.
fn self_delimited(packet: &[u8]) -> Vec<u8> {
	let (&toc, frame) = packet.split_first().unwrap();
	assert_eq!(toc & 3, 0, "only one-frame packets self-delimit here");
	let len = frame.len();
	let mut out = vec![toc];
	if len < 252 {
		out.push(len as u8);
	} else {
		let first = 252 + (len - 252) % 4;
		out.extend([first as u8, u8::try_from((len - first) / 4).unwrap()]);
	}
	out.extend_from_slice(frame);
	out
}

/// Seeds for each target, keyed by name.
///
/// `opus_decode` gets up to 64 packets of every reference stream from 1.6 s on, and of mono
/// CELT repeated into each 8-stream layout, as `decode_seed` frames them. Where the window
/// ends depends on the stream's packet duration and length; for the speech streams it reaches
/// past the silence at 2 s, where DTX streams switch to comfort noise.
///
/// `opus_encode` gets 48 frames of every mono and stereo reference stream's settings and input
/// from 1.6 s on, which reach the speech's silence at 2 s for frames of 20 ms or more, with a
/// bitrate, signal, and DTX change, a quiet frame, and a reset.
pub fn seeds() -> Vec<(&'static str, String, Vec<u8>)> {
	let mut seeds = Vec::new();
	let window = |spec: &Spec| {
		let stream = spec.reference();
		let start = stream.packets.len() * 16 / (spec.seconds * 10);
		let duration = spec.frame * 48_000 / spec.encoder.sample_rate as usize;
		(stream, duration, stream.packets.iter().skip(start).take(64))
	};
	for spec in SPECS {
		let (stream, duration, packets) = window(spec);
		let selector = (0..LAYOUTS)
			.find(|&selector| mapping(selector) == stream.mapping)
			.unwrap_or_else(|| panic!("no fuzz layout decodes {spec}"));
		let data = decode_seed(selector, duration, packets.map(Vec::as_slice));
		seeds.push(("opus_decode", spec.name.to_string(), data));
	}
	let celt = SPECS.iter().find(|spec| spec.name == "celt-fb").unwrap();
	for (selector, name) in [(6, "8-mono"), (7, "8-stereo")] {
		let (_, duration, packets) = window(celt);
		let packets: Vec<Vec<u8>> = packets
			.map(|packet| {
				[
					self_delimited(packet).repeat(usize::from(mapping(selector).streams) - 1),
					packet.clone(),
				]
				.concat()
			})
			.collect();
		let data = decode_seed(selector, duration, packets.iter().map(Vec::as_slice));
		seeds.push(("opus_decode", name.to_string(), data));
	}

	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let config = spec.encoder;
		let rate = RATES.iter().position(|&rate| rate == config.sample_rate).unwrap();
		let signal = [Signal::Auto, Signal::Voice, Signal::Music]
			.iter()
			.position(|&signal| signal == config.signal)
			.unwrap();
		let setup = rate as u8
			| (config.channels - 1) << 3
			| u8::from(config.application == Application::Audio) << 4
			| u8::from(config.dtx) << 5
			| (signal as u8) << 6;
		let kbits = u8::try_from(config.bitrate / 1_000).unwrap();
		assert_eq!(bitrate(kbits), config.bitrate, "no bitrate byte picks {spec}'s");
		let mut data = vec![setup, kbits, 80];
		let unit = config.sample_rate as usize / 400;
		let frame = FRAMES.iter().position(|&units| units * unit == spec.frame).unwrap() as u8;
		let source = SOURCES.iter().position(|&source| source == spec.source).unwrap() as u8;
		for index in 0..48 {
			match index {
				8 => data.extend_from_slice(&[0, (kbits / 2).max(12)]),
				// Music for speech, and speech for music.
				12 => data.extend_from_slice(&[1, if config.signal == Signal::Music { 1 } else { 2 }]),
				16 => data.push(2 | u8::from(!config.dtx) << 3),
				24 => data.extend_from_slice(&[0, kbits]),
				36 => data.push(3),
				_ => {}
			}
			// Frame 20 at a thousandth of the level.
			let edit = if index == 20 { 8 << 4 } else { 0 };
			data.extend_from_slice(&[4 | frame << 3, source | edit, 2]);
		}
		seeds.push(("opus_encode", spec.name.to_string(), data));
	}
	seeds
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every committed regression replays alike.
	#[test]
	fn regressions() {
		let root =
			std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
				.join("fuzz/regressions");
		for (name, target) in TARGETS {
			let dir = root.join(name);
			// Skip only a missing directory, so an unreadable one fails instead of passing empty.
			if !dir.try_exists().expect("could not check the regression directory") {
				continue;
			}
			for entry in std::fs::read_dir(dir).unwrap() {
				let path = entry.unwrap().path();
				target(&std::fs::read(&path).unwrap());
			}
		}
	}

	/// Every seed replays alike.
	#[test]
	fn seeds_replay_alike() {
		for (name, _, data) in seeds() {
			let target = TARGETS.iter().find(|(target, _)| *target == name).unwrap().1;
			target(&data);
		}
	}
}
