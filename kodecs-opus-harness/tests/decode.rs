//! Compare every checked decoder with C libopus 1.6.1 under its oracle, including surround,
//! packet loss, resets, and output gain. Check each packet's final range against the
//! encoder's on the clean stream.

use kodecs_opus_harness::stream::{Mode, SPECS, Stream};
use kodecs_opus_harness::{DecoderConfig, Diff, Implementation, MAX_FRAME, Mapping, Pattern, Version, decode};

/// Each stream codes in the mode it is named for, its DTX packets are present, and frames
/// longer than one Opus frame holds pack several to a packet.
fn check_stream(stream: &Stream) {
	let spec = stream.spec;
	let coded = stream.packets.iter().filter(|packet| packet.len() > 2);
	let in_mode = coded
		.clone()
		.filter(|packet| Mode::of(packet) == Some(spec.mode))
		.count();
	assert!(
		in_mode * 10 >= coded.count() * 9,
		"{spec}: fewer than 90% of packets code as {:?}",
		spec.mode
	);
	let dtx = stream.packets.iter().filter(|packet| packet.len() <= 2).count();
	if spec.encoder.dtx {
		assert!(dtx >= 10, "{spec}: only {dtx} DTX packets");
	}
	let millis = spec.frame * 1000 / spec.encoder.sample_rate as usize;
	let longest = if spec.mode == Mode::Silk { 60 } else { 20 };
	if millis > longest {
		let single = stream.packets.iter().filter(|packet| packet[0] & 3 == 0).count();
		assert_eq!(single, 0, "{spec}: {single} packets hold one frame");
	}
}

fn output_configs(stream: &Stream) -> Vec<DecoderConfig> {
	let native = stream.decoder(0);
	let mut configs = Vec::new();
	for sample_rate in [8_000, 12_000, 16_000, 24_000, 48_000] {
		// A single stream decodes to mono or stereo; a multistream one to its own layout.
		let mappings = if stream.mapping.streams == 1 {
			vec![Mapping::family0(1).unwrap(), Mapping::family0(2).unwrap()]
		} else {
			vec![stream.mapping.clone()]
		};
		for mapping in mappings {
			let config = DecoderConfig {
				sample_rate,
				mapping,
				gain: 0,
			};
			if config != native {
				configs.push(config);
			}
		}
	}
	configs.push(native);
	configs
}

#[test]
fn streams_match_libopus() {
	let mut failures = Vec::new();
	for spec in SPECS {
		let stream = spec.reference();
		check_stream(stream);
		check_final_ranges(stream, &mut failures);
		for config in output_configs(stream) {
			for pattern in Pattern::ALL {
				compare(stream, &config, pattern, &mut failures);
			}
		}
		compare(stream, &stream.decoder(-300), Pattern::Clean, &mut failures);
		// Output gain scales concealment and survives a reset, up to the extremes an OpusHead holds.
		for gain in [300, i16::MIN, i16::MAX] {
			for pattern in [Pattern::Single, Pattern::Reset] {
				compare(stream, &stream.decoder(gain), pattern, &mut failures);
			}
		}
	}
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}

/// Each decoder's final range after each packet matches the encoder's, as `opus_demo` checks.
fn check_final_ranges(stream: &Stream, failures: &mut Vec<String>) {
	let config = stream.decoder(0);
	let channels = config.mapping.table.len();
	let mut pcm = vec![0.0; MAX_FRAME * channels];
	for &implementation in [Implementation::Libopus(Version::V1_6_1)]
		.iter()
		.chain(Implementation::CHECKED)
	{
		let mut decoder = implementation.decoder(&config).unwrap();
		for (index, (packet, &expected)) in stream.packets.iter().zip(&stream.final_ranges).enumerate() {
			decoder.decode(packet, &mut pcm).unwrap();
			let actual = decoder.final_range().unwrap();
			if actual != expected {
				failures.push(format!(
					"{} {implementation}: packet {index} final range {actual:#x}, encoder {expected:#x}",
					stream.spec
				));
				break;
			}
		}
	}
}

fn compare(stream: &Stream, config: &DecoderConfig, pattern: Pattern, failures: &mut Vec<String>) {
	let channels = config.mapping.table.len();
	let mut reference = Implementation::Libopus(Version::V1_6_1).decoder(config).unwrap();
	let expected = decode(reference.as_mut(), config, &stream.packets, pattern).unwrap();
	for &implementation in Implementation::CHECKED {
		let mut ours = implementation.decoder(config).unwrap();
		let actual = decode(ours.as_mut(), config, &stream.packets, pattern).unwrap();
		let diff = Diff::new(&expected, &actual);
		// SNR cannot detect extra or missing silence.
		if actual.len() != expected.len() || !implementation.oracle().accepts(&diff, pattern.conceals()) {
			failures.push(format!(
				"{} {implementation} {channels}ch at {} Hz {pattern} gain {}: {} samples, expected {}: {diff}",
				stream.spec,
				config.sample_rate,
				config.gain,
				actual.len(),
				expected.len()
			));
		}
	}
}

/// C libopus's SIMD build rounds differently from its scalar one, so the suites' close checks
/// run on real SIMD rounding rather than passing an exact decode.
#[cfg(libopus_simd)]
#[test]
fn simd_libopus_is_close_not_exact() {
	let simd = Implementation::LibopusSimd(Version::V1_6_1);
	assert_eq!(simd.oracle(), kodecs_opus_harness::Oracle::Close);
	let stream = SPECS.iter().find(|spec| spec.name == "celt-fb").unwrap().reference();
	let config = stream.decoder(0);
	let mut reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
	let expected = decode(reference.as_mut(), &config, &stream.packets, Pattern::Clean).unwrap();
	let actual = decode(
		simd.decoder(&config).unwrap().as_mut(),
		&config,
		&stream.packets,
		Pattern::Clean,
	)
	.unwrap();
	assert!(
		!Diff::new(&expected, &actual).exact(),
		"C libopus's SIMD build decodes exactly"
	);
}
