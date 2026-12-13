//! Encoder controls and synthetic inputs against C libopus 1.6.1: settings changed mid-stream,
//! the getters moq-audio reads, invalid arguments, and signals that stress the encoder's analysis.

use std::fmt::Debug;

use kodecs_opus_harness::stream::{Mode, Source, Spec};
use kodecs_opus_harness::{
	Application, DecoderConfig, Diff, Encode, EncoderConfig, Error, Implementation, Mapping, Pattern, Signal, Version,
	decode, libopus,
};

/// C libopus's encoder, and each kodecs-opus tier's.
struct Encoders {
	reference: libopus::Encoder,
	ours: Vec<(Implementation, Box<dyn Encode>)>,
	channels: usize,
}

impl Encoders {
	fn new(config: &EncoderConfig) -> Self {
		Self {
			reference: Implementation::Libopus(Version::V1_6_1)
				.libopus()
				.unwrap()
				.encoder(config)
				.unwrap(),
			ours: Implementation::EXACT
				.iter()
				.map(|&implementation| (implementation, implementation.encoder(config).unwrap()))
				.collect(),
			channels: config.channels.into(),
		}
	}

	/// Apply `f` to every encoder, returning C's result when both kodecs-opus tiers return the
	/// same, else recording each that differs.
	fn each<T: PartialEq + Debug>(
		&mut self,
		label: &str,
		failures: &mut Vec<String>,
		mut f: impl FnMut(&mut dyn Encode) -> T,
	) -> Option<T> {
		let expected = f(&mut self.reference);
		let mut same = true;
		for (implementation, encoder) in &mut self.ours {
			let actual = f(encoder.as_mut());
			if actual != expected {
				failures.push(format!("{label} {implementation}: {expected:02x?} vs {actual:02x?}"));
				same = false;
			}
		}
		same.then_some(expected)
	}

	/// The getters (`OPUS_GET_BITRATE`, `OPUS_GET_IN_DTX`, `OPUS_GET_LOOKAHEAD`).
	fn getters(&mut self, label: &str, failures: &mut Vec<String>) -> bool {
		self.each(label, failures, |encoder| {
			(encoder.bitrate(), encoder.in_dtx(), encoder.lookahead())
		})
		.is_some()
	}

	/// Encode `pcm` in frames of `frame` samples per channel, calling `change` before each, and
	/// check every result, packet, final range, and getter. Returns C's packets, up to the first
	/// divergence.
	fn run(
		&mut self,
		label: &str,
		frame: usize,
		pcm: &[f32],
		failures: &mut Vec<String>,
		mut change: impl FnMut(usize, &mut dyn Encode) -> Result<(), Error>,
	) -> Vec<Vec<u8>> {
		let mut packets = Vec::new();
		if !self.getters(&format!("{label} before any packet"), failures) {
			return packets;
		}
		for (index, input) in pcm.chunks_exact(frame * self.channels).enumerate() {
			let at = format!("{label} packet {index}");
			if self
				.each(&format!("{at} change"), failures, |encoder| change(index, encoder))
				.is_none()
			{
				break;
			}
			// libopus 1.6.1 forces mono for good after a delayed stereo to mono switch, a
			// divergence kodecs-opus keeps (tests/encode_mono_latch.rs); undo it so every packet
			// still compares.
			self.reference.unforce_channels().unwrap();
			let coded = self.each(&at, failures, |encoder| {
				let mut packet = vec![0; 1275 * 3];
				let len = encoder.encode(input, &mut packet)?;
				packet.truncate(len);
				Ok::<_, Error>((packet, encoder.final_range()?))
			});
			let Some(coded) = coded else { break };
			let Ok((packet, _)) = coded else {
				// Every input here is valid, so an error all share is still a failure.
				failures.push(format!("{at}: every encoder failed: {coded:?}"));
				break;
			};
			if !self.getters(&at, failures) {
				break;
			}
			packets.push(packet);
		}
		packets
	}
}

/// A deterministic xorshift stream.
fn rng(mut state: u64) -> impl FnMut() -> u64 {
	move || {
		state ^= state << 13;
		state ^= state >> 7;
		state ^= state << 17;
		state
	}
}

fn config(sample_rate: u32, channels: u8, application: Application, signal: Signal, bitrate: u32) -> EncoderConfig {
	EncoderConfig {
		sample_rate,
		channels,
		application,
		signal,
		dtx: false,
		bitrate,
	}
}

/// The settings both tests below sweep: every tuning, mono and stereo, narrowband to fullband.
fn configs() -> [EncoderConfig; 6] {
	[
		config(8_000, 1, Application::Voip, Signal::Voice, 12_000),
		config(16_000, 1, Application::Voip, Signal::Voice, 20_000),
		config(24_000, 2, Application::Voip, Signal::Auto, 32_000),
		config(48_000, 2, Application::Voip, Signal::Voice, 48_000),
		config(48_000, 1, Application::Audio, Signal::Auto, 64_000),
		config(48_000, 2, Application::Audio, Signal::Music, 96_000),
	]
}

/// Bitrate, signal, and DTX changes every few packets, invalid bitrates among them, code the
/// same packets with the same getters on both kodecs-opus tiers as on C, and fail alike.
#[test]
fn mid_stream_changes_match_libopus() {
	let mut next = rng(0x5851_f42d_4c95_7f2d);
	let mut failures = Vec::new();
	for config in configs() {
		for source in [Source::Speech, Source::Music] {
			let spec = Spec {
				name: "changes",
				encoder: config,
				frame: config.sample_rate as usize / 50,
				source,
				seconds: 4,
				mode: Mode::Celt,
			};
			let mut encoders = Encoders::new(&config);
			let label = format!("{config:?} {source:?}");
			// One roll per packet, shared so every encoder makes the same change.
			let rolls: Vec<u64> = (0..spec.seconds * 50).map(|_| next()).collect();
			encoders.run(&label, spec.frame, &spec.pcm(), &mut failures, |index, encoder| {
				let roll = rolls[index];
				if index == 0 || !roll.is_multiple_of(4) {
					return Ok(());
				}
				match roll >> 8 & 3 {
					0 | 1 => encoder.set_bitrate(
						[0, 1, 6_000, 12_000, 24_000, 64_000, 160_000, 1_000_000, u32::MAX][(roll >> 16) as usize % 9],
					),
					2 => encoder.set_signal([Signal::Auto, Signal::Voice, Signal::Music][(roll >> 16) as usize % 3]),
					_ => encoder.set_dtx(roll >> 16 & 1 == 1),
				}
			});
		}
	}
	assert!(failures.is_empty(), "encoders differ:\n{}", failures.join("\n"));
}

/// Pure tones (which tonality analysis detects), impulses, noise, a DC offset, and hard-panned
/// and phase-inverted stereo code the same packets on both kodecs-opus tiers as on C, with DTX
/// on and off, and those packets decode alike, clean and lossy.
#[test]
fn synthetic_signals_match_libopus() {
	let mut failures = Vec::new();
	for config in configs() {
		for dtx in [false, true] {
			let config = EncoderConfig { dtx, ..config };
			// Panning and phase only differ from music with a second channel.
			let sources = Source::SYNTHETIC
				.into_iter()
				.filter(|source| config.channels == 2 || !matches!(source, Source::HardPan | Source::PhaseInvert));
			for source in sources {
				let spec = Spec {
					name: "synthetic",
					encoder: config,
					frame: config.sample_rate as usize / 50,
					source,
					seconds: 2,
					mode: Mode::Celt,
				};
				let label = format!("{config:?} {source:?}");
				let packets = Encoders::new(&config).run(&label, spec.frame, &spec.pcm(), &mut failures, |_, _| Ok(()));
				let decoder = DecoderConfig {
					sample_rate: 48_000,
					mapping: Mapping::family0(config.channels).unwrap(),
					gain: 0,
				};
				for pattern in [Pattern::Clean, Pattern::Single] {
					let mut reference = Implementation::Libopus(Version::V1_6_1).decoder(&decoder).unwrap();
					let expected = decode(reference.as_mut(), &decoder, &packets, pattern).unwrap();
					for &implementation in Implementation::EXACT {
						let mut ours = implementation.decoder(&decoder).unwrap();
						let actual = decode(ours.as_mut(), &decoder, &packets, pattern).unwrap();
						let diff = Diff::new(&expected, &actual);
						if !diff.exact() {
							failures.push(format!("{label} {implementation} decode {pattern}: {diff}"));
						}
					}
				}
			}
		}
	}
	assert!(failures.is_empty(), "codecs differ:\n{}", failures.join("\n"));
}

/// Invalid rates, channel counts, bitrates, frame sizes, and packet buffers fail on both
/// kodecs-opus tiers as on C, and the valid ones among them succeed alike.
#[test]
fn invalid_encoder_arguments_match_libopus() {
	let mut failures = Vec::new();
	let created = |config: &EncoderConfig, implementation: Implementation| implementation.encoder(config).map(drop);
	// More than 2 channels takes C's surround encoder here, which kodecs-opus lacks.
	for sample_rate in [0, 1, 7_999, 11_025, 44_100, 96_000, 8_000, 48_000] {
		for channels in 0..=2 {
			let config = config(sample_rate, channels, Application::Voip, Signal::Auto, 32_000);
			let expected = created(&config, Implementation::Libopus(Version::V1_6_1));
			for &implementation in Implementation::EXACT {
				let actual = created(&config, implementation);
				if actual != expected {
					failures.push(format!(
						"create {config:?} {implementation}: {expected:?} vs {actual:?}"
					));
				}
			}
		}
	}

	for bitrate in [
		0,
		1,
		499,
		500,
		750_000,
		1_600_000,
		i32::MAX as u32,
		i32::MAX as u32 + 1,
		u32::MAX,
	] {
		let mut encoders = Encoders::new(&config(48_000, 2, Application::Audio, Signal::Auto, 32_000));
		encoders.each(&format!("bitrate {bitrate}"), &mut failures, |encoder| {
			(encoder.set_bitrate(bitrate), encoder.bitrate())
		});
	}

	let mut encoders = Encoders::new(&config(48_000, 2, Application::Audio, Signal::Auto, 64_000));
	let pcm = Spec {
		name: "frames",
		encoder: config(48_000, 2, Application::Audio, Signal::Music, 64_000),
		frame: 5_760,
		source: Source::Music,
		seconds: 1,
		mode: Mode::Celt,
	}
	.pcm();
	// Every valid frame size, and the lengths around them, into buffers too small and large.
	for frame in [
		0, 1, 119, 120, 121, 240, 480, 960, 1_920, 2_880, 3_840, 4_800, 5_760, 5_761, 6_000, 11_520,
	] {
		for room in [0, 1, 2, 3, 10, 1275 * 6] {
			let input = &pcm[..frame * 2];
			encoders.each(
				&format!("encode {frame} samples into {room} bytes"),
				&mut failures,
				|encoder| {
					let mut packet = vec![0; room];
					let len = encoder.encode(input, &mut packet)?;
					packet.truncate(len);
					Ok::<_, Error>((packet, encoder.final_range()?))
				},
			);
		}
	}
	assert!(failures.is_empty(), "encoders differ:\n{}", failures.join("\n"));
}
