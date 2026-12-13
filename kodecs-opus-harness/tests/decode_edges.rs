//! Decoder edges against C libopus 1.6.1: invalid arguments, concealment past 120 ms, and
//! random, truncated, and mismatched multistream packets, whose streams but the last are
//! self-delimited.

use std::fmt::Debug;

use kodecs_opus_harness::stream::SPECS;
use kodecs_opus_harness::{Decode, DecoderConfig, Diff, Error, Implementation, MAX_FRAME, Mapping, Version};

/// C libopus's decoder, and each kodecs-opus tier's.
struct Decoders {
	reference: Box<dyn Decode>,
	ours: Vec<(Implementation, Box<dyn Decode>)>,
	channels: usize,
}

impl Decoders {
	fn new(config: &DecoderConfig) -> Self {
		Self {
			reference: Implementation::Libopus(Version::V1_6_1).decoder(config).unwrap(),
			ours: Implementation::EXACT
				.iter()
				.map(|&implementation| (implementation, implementation.decoder(config).unwrap()))
				.collect(),
			channels: config.mapping.table.len(),
		}
	}

	/// Decode `packet` with room for `room` samples per channel in every decoder, recording each
	/// kodecs-opus tier whose result, output, or final range differs from C's. Returns whether C
	/// decoded it when all agree, or `None`.
	fn decode(&mut self, label: &str, packet: &[u8], room: usize, failures: &mut Vec<String>) -> Option<bool> {
		let channels = self.channels;
		let run = |decoder: &mut dyn Decode| {
			let mut pcm = vec![0.0; room * channels];
			let samples = decoder.decode(packet, &mut pcm)?;
			pcm.truncate(samples * channels);
			Ok::<_, Error>((pcm, decoder.final_range()?))
		};
		let expected = run(self.reference.as_mut());
		let mut same = true;
		for (implementation, decoder) in &mut self.ours {
			let actual = run(decoder.as_mut());
			let matches = match (&expected, &actual) {
				(Ok((e, e_range)), Ok((a, a_range))) => Diff::new(e, a).exact() && e_range == a_range,
				(e, a) => e.as_ref().err() == a.as_ref().err(),
			};
			if !matches {
				failures.push(format!(
					"{label} {implementation} ({} bytes {:02x?}): {} vs {}",
					packet.len(),
					&packet[..packet.len().min(16)],
					summary(&expected),
					summary(&actual)
				));
				same = false;
			}
		}
		same.then_some(expected.is_ok())
	}
}

fn summary(result: &Result<(Vec<f32>, u32), Error>) -> String {
	match result {
		Ok((pcm, range)) => format!("{} samples, range {range:#x}", pcm.len()),
		Err(err) => format!("{err:?}"),
	}
}

fn compare<T: PartialEq + Debug>(label: &str, expected: T, actual: T, failures: &mut Vec<String>) {
	if actual != expected {
		failures.push(format!("{label}: {expected:?} vs {actual:?}"));
	}
}

fn mapping(streams: u8, coupled: u8, table: Vec<u8>) -> Mapping {
	Mapping {
		streams,
		coupled,
		table,
	}
}

/// Invalid rates, mappings, buffers, and packets fail on both kodecs-opus tiers as on C, and
/// the valid ones among them decode alike.
#[test]
fn invalid_decoder_arguments_match_libopus() {
	let mut failures = Vec::new();
	let mappings = [
		Mapping::family0(1).unwrap(),
		Mapping::family0(2).unwrap(),
		mapping(0, 0, vec![0]),
		mapping(1, 2, vec![0, 1]),
		mapping(1, 0, vec![1]),
		mapping(1, 0, vec![]),
		mapping(1, 0, vec![255]),
		mapping(2, 1, vec![0, 1, 2, 255]),
		// 255 decoded channels, the most, and one past it.
		mapping(200, 55, vec![254]),
		mapping(200, 56, vec![0]),
		// 256 output channels.
		mapping(1, 0, vec![0; 256]),
	];
	for sample_rate in [0, 44_100, 96_000, 8_000, 48_000] {
		for mapping in &mappings {
			let config = DecoderConfig {
				sample_rate,
				mapping: mapping.clone(),
				gain: 0,
			};
			let expected = Implementation::Libopus(Version::V1_6_1).decoder(&config).map(drop);
			for &implementation in Implementation::EXACT {
				let actual = implementation.decoder(&config).map(drop);
				compare(
					&format!("create {sample_rate} Hz {mapping:?} {implementation}"),
					&expected,
					&actual,
					&mut failures,
				);
			}
		}
	}

	let stream = SPECS
		.iter()
		.find(|spec| spec.name == "celt-fb-stereo")
		.unwrap()
		.reference();
	let config = stream.decoder(0);
	let packet = &stream.packets[10];
	let invalid: [&[u8]; 8] = [
		&[0x03],
		&[0x03, 0x00],
		&[0x03, 49],
		&[0xfb, 0x83, 0x00],
		&[0x01, 1, 2],
		&[0x02, 0xfc],
		&[0x02, 0xfd, 0xff, 0],
		&[0xfc; 1300],
	];
	for room in [
		0,
		1,
		119,
		120,
		121,
		959,
		960,
		1_000,
		MAX_FRAME,
		MAX_FRAME + 120,
		2 * MAX_FRAME,
	] {
		let mut decoders = Decoders::new(&config);
		decoders.decode(&format!("packet in {room}"), packet, room, &mut failures);
		decoders.decode(&format!("loss in {room}"), &[], room, &mut failures);
		for (index, invalid) in invalid.iter().enumerate() {
			decoders.decode(&format!("invalid {index} in {room}"), invalid, room, &mut failures);
		}
	}
	assert!(failures.is_empty(), "decoders differ:\n{}", failures.join("\n"));
}

/// A gap longer than 120 ms conceals 120 ms a call, in every mode at 8, 24, and 48 kHz, and
/// decoding resumes alike after it.
#[test]
fn long_concealment_matches_libopus() {
	let mut failures = Vec::new();
	for spec in SPECS {
		let stream = spec.reference();
		for sample_rate in [8_000, 24_000, 48_000] {
			let config = DecoderConfig {
				sample_rate,
				..stream.decoder(0)
			};
			let mut decoders = Decoders::new(&config);
			let ms = sample_rate as usize / 1000;
			'stream: for (index, packet) in stream.packets.iter().enumerate().take(40) {
				let label = format!("{spec} at {sample_rate} Hz packet {index}");
				if decoders.decode(&label, packet, MAX_FRAME, &mut failures).is_none() {
					break;
				}
				// 300 ms of loss after packet 10, asked for in one call and then as it returns.
				if index == 10 {
					for room in [300 * ms, 180 * ms, 125 * ms, 2 * MAX_FRAME] {
						if decoders
							.decode(&format!("{label} loss of {room}"), &[], room, &mut failures)
							.is_none()
						{
							break 'stream;
						}
					}
				}
			}
		}
	}
	assert!(failures.is_empty(), "decoders differ:\n{}", failures.join("\n"));
}

/// The self-delimited framing of a multistream packet's first stream (RFC 6716 Appendix B), for
/// every TOC byte and the first length bytes, ahead of a valid last stream: kodecs-opus must
/// find that stream where C does, or fail alike.
#[test]
fn self_delimited_framing_matches_libopus() {
	let mut failures = Vec::new();
	let config = DecoderConfig {
		sample_rate: 48_000,
		mapping: mapping(2, 0, vec![0, 1]),
		gain: 0,
	};
	let mut decoders = Decoders::new(&config);
	// A 20 ms CELT frame of silence, then a valid trailing stream that only decodes alike if
	// the first one's framing was parsed alike.
	let last: &[u8] = &[0xf8, 0xff, 0xfe];
	let mut decoded = 0;
	'sweep: for toc in 0..=u8::MAX {
		for header in [0, 1, 2, 3, 0x41, 0x42, 0x81, 0x82, 0xc1, 0xc2, 0xfb, 0xfc, 0xff] {
			// Small sizes and padding lengths, so most framings fit; 0xfc and up take a second
			// size byte.
			for fill in [0, 1, 2, 3, 0xfc] {
				for len in [0, 1, 2, 3, 4, 6, 12] {
					let packet = [&[toc, header][..], &vec![fill; len], last].concat();
					let label = format!("toc {toc:#04x} header {header:#04x} fill {fill} len {len}");
					let Some(ok) = decoders.decode(&label, &packet, MAX_FRAME, &mut failures) else {
						break 'sweep;
					};
					decoded += usize::from(ok);
				}
			}
		}
	}
	assert!(failures.is_empty(), "decoders differ:\n{}", failures.join("\n"));
	// So a change to the sweep that leaves every framing invalid fails rather than checks nothing.
	assert!(decoded >= 1000, "only {decoded} framings decoded");
}

/// Real 5.1 and 7.1 packets, truncated, corrupted, spliced with other streams' durations, or
/// replaced by random bytes, with losses between, decode alike on 5.1, 7.1, and a layout with
/// silent channels, at 8, 16, and 48 kHz.
#[test]
fn malformed_multistream_packets_match_libopus() {
	let mut rng = 0x2545_f491_4f6c_dd1du64;
	let mut next = move || {
		rng ^= rng << 13;
		rng ^= rng >> 7;
		rng ^= rng << 17;
		rng
	};
	let surround = |name: &str| SPECS.iter().find(|spec| spec.name == name).unwrap().reference();
	let streams = [surround("surround-5.1"), surround("surround-7.1")];
	// Elementary packets of every duration, to splice in as a mismatched stream.
	let foreign: Vec<&[u8]> = SPECS
		.iter()
		.filter(|spec| spec.encoder.channels <= 2)
		.map(|spec| spec.reference().packets[20].as_slice())
		.collect();
	let mut failures = Vec::new();
	for stream in &streams {
		let silent = Mapping {
			table: stream
				.mapping
				.table
				.iter()
				.map(|&c| if c % 3 == 0 { 255 } else { c })
				.collect(),
			..stream.mapping.clone()
		};
		for mapping in [stream.mapping.clone(), silent] {
			for sample_rate in [8_000, 16_000, 48_000] {
				let config = DecoderConfig {
					sample_rate,
					mapping: mapping.clone(),
					gain: 0,
				};
				let mut decoders = Decoders::new(&config);
				for index in 0..300 {
					let roll = next();
					let source = &stream.packets[index % stream.packets.len()];
					let mut packet = source.clone();
					match roll % 8 {
						// Truncated anywhere, including inside a self-delimited length.
						0 | 1 => packet.truncate((roll >> 8) as usize % packet.len()),
						// A few bytes corrupted, mostly near the front where the framing is.
						2 | 3 => {
							for flip in 0..1 + (roll >> 8) % 4 {
								let span = if flip == 0 { 8 } else { packet.len() };
								let at = (next() as usize) % span.min(packet.len());
								packet[at] ^= next() as u8 | 1;
							}
						}
						// The last stream swapped for one of another duration or mode.
						4 => {
							let other = foreign[(roll >> 8) as usize % foreign.len()];
							let cut = last_stream(source, usize::from(mapping.streams)).unwrap_or(0);
							packet.truncate(cut);
							packet.extend_from_slice(other);
						}
						// Random bytes.
						5 => {
							let len = 1 + (roll >> 8) as usize % 400;
							packet = (0..len).map(|_| next() as u8).collect();
						}
						6 => packet.clear(),
						_ => {}
					}
					let room = if packet.is_empty() {
						20 * sample_rate as usize / 1000
					} else {
						MAX_FRAME
					};
					let label = format!("{} {mapping:?} at {sample_rate} Hz packet {index}", stream.spec);
					if decoders.decode(&label, &packet, room, &mut failures).is_none() {
						break;
					}
				}
			}
		}
	}
	assert!(failures.is_empty(), "decoders differ:\n{}", failures.join("\n"));
}

/// The offset of the last of `streams` elementary streams in a valid multistream `packet`,
/// found from each self-delimited stream's length: one frame (code 0) behind one or two size
/// bytes, as libopus's surround encoder writes every 20 ms packet.
fn last_stream(packet: &[u8], streams: usize) -> Option<usize> {
	let mut at = 0;
	for _ in 1..streams {
		if packet.get(at)? & 3 != 0 {
			return None;
		}
		let (size, bytes) = match *packet.get(at + 1)? {
			small @ 0..=251 => (usize::from(small), 1),
			large => (usize::from(large) + 4 * usize::from(*packet.get(at + 2)?), 2),
		};
		at += 1 + bytes + size;
	}
	Some(at)
}
