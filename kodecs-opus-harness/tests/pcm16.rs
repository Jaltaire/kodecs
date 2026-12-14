//! The 16-bit entry points match C libopus 1.6.1's: `opus_multistream_decode`, which soft clips
//! before converting, and `opus_encode`, which codes at 16 bits of input resolution.

use kodecs_opus_harness::stream::{SPECS, Stream};
use kodecs_opus_harness::{
	Application, DecoderConfig, EncoderConfig, Implementation, MAX_FRAME, Mapping, Pattern, Signal, Version, decode,
	decode_i16, vectors,
};

const REFERENCE: Implementation = Implementation::Libopus(Version::V1_6_1);

fn configs(stream: &Stream) -> Vec<DecoderConfig> {
	let mut configs = vec![stream.decoder(0), stream.decoder(-300), stream.decoder(i16::MAX)];
	if stream.mapping.streams == 1 {
		for sample_rate in [8_000, 16_000, 48_000] {
			for channels in [1, 2] {
				configs.push(DecoderConfig {
					sample_rate,
					mapping: Mapping::family0(channels).unwrap(),
					gain: 0,
				});
			}
		}
	}
	configs
}

/// Compare every exact implementation's 16-bit decode of `packets` with C libopus's.
fn compare(label: &str, config: &DecoderConfig, packets: &[Vec<u8>], pattern: Pattern, failures: &mut Vec<String>) {
	let mut reference = REFERENCE.decoder(config).unwrap();
	let expected = decode_i16(reference.as_mut(), config, packets, pattern).unwrap();
	for &implementation in Implementation::EXACT {
		let mut ours = implementation.decoder(config).unwrap();
		let actual = decode_i16(ours.as_mut(), config, packets, pattern).unwrap();
		if let Some(index) = (0..expected.len().max(actual.len())).find(|&i| expected.get(i) != actual.get(i)) {
			failures.push(format!(
				"{label} {implementation} {}ch at {} Hz {pattern} gain {}: sample {index} of {} is {:?}, expected {:?}",
				config.mapping.table.len(),
				config.sample_rate,
				config.gain,
				expected.len(),
				actual.get(index),
				expected.get(index)
			));
		}
	}
}

#[test]
fn streams_decode_as_libopus() {
	let mut failures = Vec::new();
	for spec in SPECS {
		let stream = spec.reference();
		for config in configs(stream) {
			for pattern in Pattern::ALL {
				compare(spec.name, &config, &stream.packets, pattern, &mut failures);
			}
		}
	}
	assert!(failures.is_empty(), "16-bit decodes differ:\n{}", failures.join("\n"));
}

/// A square wave at full scale, which the codec rings past full scale on decode.
fn square(channels: usize, frames: usize) -> Vec<i16> {
	(0..frames * 960 * channels)
		.map(|index| {
			let period = 48_000 / 110 + index % channels;
			if (index / channels) % period < period / 2 {
				i16::MAX
			} else {
				i16::MIN
			}
		})
		.collect()
}

/// The stream C libopus encodes from `pcm` with `config`, 20 ms a packet.
fn encode_reference(config: &EncoderConfig, pcm: &[i16]) -> Vec<Vec<u8>> {
	let mut encoder = REFERENCE.encoder(config).unwrap();
	let mut packet = vec![0u8; 1275 * 2];
	pcm.chunks_exact(960 * usize::from(config.channels))
		.map(|frame| {
			let len = encoder.encode_i16(frame, &mut packet).unwrap();
			packet[..len].to_vec()
		})
		.collect()
}

const CLIPPING_CHANNELS: u8 = 2;

fn clipping_stream() -> (EncoderConfig, Vec<Vec<u8>>) {
	let config = EncoderConfig {
		sample_rate: 48_000,
		channels: CLIPPING_CHANNELS,
		application: Application::Audio,
		signal: Signal::Music,
		dtx: false,
		bitrate: 128_000,
	};
	let packets = encode_reference(&config, &square(CLIPPING_CHANNELS.into(), 50));
	(config, packets)
}

/// The square wave's decode passes full scale, so the soft clip is what these compare.
#[test]
fn loud_streams_decode_as_libopus() {
	let (_, packets) = clipping_stream();
	let mut failures = Vec::new();
	for channels in [1, 2] {
		let config = DecoderConfig {
			sample_rate: 48_000,
			mapping: Mapping::family0(channels).unwrap(),
			gain: 0,
		};
		let mut reference = REFERENCE.decoder(&config).unwrap();
		let float = decode(reference.as_mut(), &config, &packets, Pattern::Clean).unwrap();
		let past = float.iter().filter(|sample| sample.abs() > 1.0).count();
		assert!(past > 100, "{channels}ch: only {past} samples pass full scale");
		for pattern in Pattern::ALL {
			compare("square", &config, &packets, pattern, &mut failures);
		}
	}
	assert!(failures.is_empty(), "16-bit decodes differ:\n{}", failures.join("\n"));
}

/// A float decode forgets the soft clip's curve and a lost packet keeps it, in either order.
#[test]
fn float_and_i16_decodes_interleave_as_libopus() {
	let (_, packets) = clipping_stream();
	let config = DecoderConfig {
		sample_rate: 48_000,
		mapping: Mapping::family0(2).unwrap(),
		gain: 0,
	};
	let run = |implementation: Implementation| {
		let mut decoder = implementation.decoder(&config).unwrap();
		let (mut float, mut fixed) = (vec![0.0; MAX_FRAME * 2], vec![0; MAX_FRAME * 2]);
		let mut out = Vec::new();
		for (index, packet) in packets.iter().enumerate() {
			let samples = match index % 5 {
				0 => decoder.decode(packet, &mut float).unwrap(),
				3 => decoder.decode_i16(&[], &mut fixed[..960 * 2]).unwrap(),
				_ => decoder.decode_i16(packet, &mut fixed).unwrap(),
			};
			if index % 5 == 0 {
				out.extend(float[..samples * 2].iter().map(|sample| sample.to_bits()));
			} else {
				out.extend(fixed[..samples * 2].iter().map(|&sample| sample as u32));
			}
		}
		out
	};
	let expected = run(REFERENCE);
	for &implementation in Implementation::EXACT {
		assert_eq!(run(implementation), expected, "{implementation}");
	}
}

#[test]
fn vectors_decode_as_libopus() {
	let mut failures = Vec::new();
	for number in 1..=vectors::COUNT {
		let packets: Vec<Vec<u8>> = vectors::packets(number).into_iter().map(|packet| packet.data).collect();
		for channels in [1, 2] {
			let config = DecoderConfig {
				sample_rate: 48_000,
				mapping: Mapping::family0(channels).unwrap(),
				gain: 0,
			};
			compare(
				&format!("testvector{number:02}"),
				&config,
				&packets,
				Pattern::Clean,
				&mut failures,
			);
		}
	}
	assert!(failures.is_empty(), "16-bit decodes differ:\n{}", failures.join("\n"));
}

#[test]
fn packets_match_libopus() {
	let mut failures = Vec::new();
	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let expected = spec.encode_i16(REFERENCE).unwrap();
		for &implementation in Implementation::EXACT {
			let actual = spec.encode_i16(implementation).unwrap();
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
	}
	assert!(failures.is_empty(), "16-bit encodes differ:\n{}", failures.join("\n"));
}

/// Quiet speech, where the 16 bits `opus_encode` assumes move the analysis's noise floor: C
/// libopus codes it differently from the same samples through `opus_encode_float`, and the
/// exact implementations code it as `opus_encode` does.
#[test]
fn quiet_input_codes_at_16_bits() {
	let spec = SPECS.iter().find(|spec| spec.name == "hybrid-fb").unwrap();
	let pcm: Vec<i16> = spec.pcm().iter().map(|sample| (sample * 64.0).round() as i16).collect();
	let encode = |implementation: Implementation, float: bool| {
		let mut encoder = implementation.encoder(&spec.encoder).unwrap();
		let mut packet = vec![0u8; 1275];
		pcm.chunks_exact(spec.frame)
			.map(|frame| {
				let len = if float {
					let frame: Vec<f32> = frame.iter().map(|&sample| f32::from(sample) / 32768.0).collect();
					encoder.encode(&frame, &mut packet).unwrap()
				} else {
					encoder.encode_i16(frame, &mut packet).unwrap()
				};
				packet[..len].to_vec()
			})
			.collect::<Vec<_>>()
	};
	let expected = encode(REFERENCE, false);
	assert_ne!(
		encode(REFERENCE, true),
		expected,
		"the input depth changes nothing here"
	);
	for &implementation in Implementation::EXACT {
		assert!(
			encode(implementation, false) == expected,
			"{implementation} codes otherwise"
		);
	}
}
