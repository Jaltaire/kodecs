//! Opus test streams generated from synthetic speech, music and other signals.
//!
//! The mono and stereo cases cover moq-audio's voice, music and automatic tunings.
//! Voice also runs with discontinuous transmission disabled. C libopus supplies the
//! 5.1 and 7.1 family 1 streams, which moq-audio only decodes.

use std::f32::consts::TAU;
use std::fmt;
use std::sync::OnceLock;

use crate::{Application, DecoderConfig, EncoderConfig, Error, Implementation, Mapping, Signal, Version};

/// Which Opus mode a packet codes in, by its TOC byte (RFC 6716 §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
	/// SILK linear prediction across the coded band.
	Silk,
	/// SILK for the low frequencies and CELT for the high frequencies.
	Hybrid,
	/// CELT transform coding across the coded band.
	Celt,
}

impl Mode {
	/// The mode of `packet`'s first frame, or `None` for an empty packet.
	pub fn of(packet: &[u8]) -> Option<Self> {
		Some(match packet.first()? >> 3 {
			0..=11 => Self::Silk,
			12..=15 => Self::Hybrid,
			_ => Self::Celt,
		})
	}
}

/// What the input sounds like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
	/// Voiced and unvoiced syllables, with a second of silence for discontinuous transmission.
	Speech,
	/// Chords and percussion.
	Music,
	/// A pure 1 kHz sine, which drives tonality detection's tone path.
	Tone,
	/// Clicks every 100 ms on silence, the sharpest transient.
	Impulse,
	/// White noise.
	Noise,
	/// Music riding on a DC offset of 0.3.
	Dc,
	/// Music in the first channel only, the rest silent.
	HardPan,
	/// Music in the first channel, and every other channel its negation.
	PhaseInvert,
}

impl Source {
	/// The synthetic signals beyond speech and music, which stress the encoder's analysis.
	pub const SYNTHETIC: [Self; 6] = [
		Self::Tone,
		Self::Impulse,
		Self::Noise,
		Self::Dc,
		Self::HardPan,
		Self::PhaseInvert,
	];
}

/// One test signal and its encoding parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
	/// Case name used in test reports and benchmarks.
	pub name: &'static str,
	/// Input format and tuning for the generated samples.
	pub encoder: EncoderConfig,
	/// Samples per channel in each packet.
	pub frame: usize,
	/// Signal to synthesize for the encoder.
	pub source: Source,
	/// Seconds of input.
	pub seconds: usize,
	/// The mode most of its packets must code in, so a library change that moves the stream
	/// to another mode fails rather than silently testing something else.
	pub mode: Mode,
}

impl fmt::Display for Spec {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.write_str(self.name)
	}
}

/// Each case chooses whether to keep the DTX that moq-audio enables for `Voice`.
const fn voice(sample_rate: u32, channels: u8, bitrate: u32, dtx: bool) -> EncoderConfig {
	EncoderConfig {
		sample_rate,
		channels,
		application: Application::Voip,
		signal: Signal::Voice,
		dtx,
		bitrate,
	}
}

/// moq-audio's `Music` tuning.
const fn music(channels: u8, bitrate: u32) -> EncoderConfig {
	EncoderConfig {
		sample_rate: 48_000,
		channels,
		application: Application::Audio,
		signal: Signal::Music,
		dtx: false,
		bitrate,
	}
}

/// Every stream the harness checks.
pub const SPECS: &[Spec] = &[
	Spec {
		name: "silk-nb",
		encoder: voice(8_000, 1, 12_000, false),
		frame: 160,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Silk,
	},
	Spec {
		name: "silk-wb",
		encoder: voice(16_000, 1, 20_000, false),
		frame: 320,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Silk,
	},
	Spec {
		name: "silk-wb-stereo",
		encoder: voice(16_000, 2, 32_000, false),
		frame: 320,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Silk,
	},
	Spec {
		name: "silk-wb-60ms",
		encoder: voice(16_000, 1, 16_000, false),
		frame: 960,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Silk,
	},
	Spec {
		name: "silk-dtx",
		encoder: voice(16_000, 1, 16_000, true),
		frame: 320,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Silk,
	},
	Spec {
		name: "hybrid-swb",
		encoder: voice(24_000, 1, 24_000, false),
		frame: 480,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Hybrid,
	},
	Spec {
		name: "hybrid-fb",
		encoder: voice(48_000, 1, 32_000, false),
		frame: 960,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Hybrid,
	},
	Spec {
		name: "hybrid-fb-stereo",
		encoder: voice(48_000, 2, 48_000, false),
		frame: 960,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Hybrid,
	},
	Spec {
		name: "hybrid-dtx",
		encoder: voice(48_000, 1, 32_000, true),
		frame: 960,
		source: Source::Speech,
		seconds: 4,
		mode: Mode::Hybrid,
	},
	Spec {
		name: "celt-fb",
		encoder: music(1, 64_000),
		frame: 960,
		source: Source::Music,
		seconds: 3,
		mode: Mode::Celt,
	},
	Spec {
		name: "celt-fb-stereo",
		encoder: music(2, 96_000),
		frame: 960,
		source: Source::Music,
		seconds: 3,
		mode: Mode::Celt,
	},
	Spec {
		name: "celt-2.5ms",
		encoder: music(2, 128_000),
		frame: 120,
		source: Source::Music,
		seconds: 3,
		mode: Mode::Celt,
	},
	Spec {
		name: "celt-10ms",
		encoder: music(2, 128_000),
		frame: 480,
		source: Source::Music,
		seconds: 3,
		mode: Mode::Celt,
	},
	Spec {
		name: "celt-40ms",
		encoder: music(2, 96_000),
		frame: 1920,
		source: Source::Music,
		seconds: 3,
		mode: Mode::Celt,
	},
	Spec {
		name: "celt-auto",
		encoder: EncoderConfig {
			sample_rate: 48_000,
			channels: 2,
			application: Application::Audio,
			signal: Signal::Auto,
			dtx: false,
			bitrate: 64_000,
		},
		frame: 960,
		source: Source::Music,
		seconds: 3,
		mode: Mode::Celt,
	},
	Spec {
		name: "surround-5.1",
		encoder: music(6, 256_000),
		frame: 960,
		source: Source::Music,
		seconds: 3,
		mode: Mode::Celt,
	},
	Spec {
		name: "surround-7.1",
		encoder: music(8, 320_000),
		frame: 960,
		source: Source::Music,
		seconds: 3,
		mode: Mode::Celt,
	},
];

/// A stream's packets, and how to decode them.
#[derive(Clone, Debug)]
pub struct Stream {
	/// How the harness produced the packets.
	pub spec: Spec,
	/// Encoded packets in playback order.
	pub packets: Vec<Vec<u8>>,
	/// The encoder's final range after each packet, which a decoder's matches.
	pub final_ranges: Vec<u32>,
	/// Channel mapping needed to decode this stream.
	pub mapping: Mapping,
}

impl Stream {
	/// A 48 kHz decoder for this stream, as moq-audio opens one, with `gain`.
	pub fn decoder(&self, gain: i16) -> DecoderConfig {
		DecoderConfig {
			sample_rate: 48_000,
			mapping: self.mapping.clone(),
			gain,
		}
	}
}

impl Spec {
	/// The interleaved input.
	pub fn pcm(&self) -> Vec<f32> {
		let rate = self.encoder.sample_rate as f32;
		let channels = usize::from(self.encoder.channels);
		let len = self.encoder.sample_rate as usize * self.seconds;
		let mut out = vec![0.0; len * channels];
		for channel in 0..channels {
			let mut synth = Synth::new(self.source, channel, rate);
			for frame in out.chunks_exact_mut(channels) {
				frame[channel] = match self.source {
					Source::HardPan if channel > 0 => 0.0,
					Source::PhaseInvert if channel > 0 => -frame[0],
					_ => synth.next(),
				};
			}
		}
		out
	}

	/// The stream `implementation` encodes from [`Self::pcm`].
	///
	/// A surround stream only C libopus encodes, since moq-audio has no multistream encoder;
	/// any other implementation returns [`Error::Unimplemented`] for it.
	pub fn encode(&self, implementation: Implementation) -> Result<Stream, Error> {
		self.encode_as(implementation, false)
	}

	/// [`Self::pcm`] rounded to 16 bits, as an `opus_encode` caller would hold it.
	pub fn pcm_i16(&self) -> Vec<i16> {
		self.pcm()
			.iter()
			.map(|sample| (sample * 32768.0).clamp(-32768.0, 32767.0).round_ties_even() as i16)
			.collect()
	}

	/// The stream `implementation` encodes from [`Self::pcm_i16`] through
	/// [`Encode::encode_i16`](crate::Encode::encode_i16), as [`Self::encode`] does from floats.
	pub fn encode_i16(&self, implementation: Implementation) -> Result<Stream, Error> {
		self.encode_as(implementation, true)
	}

	fn encode_as(&self, implementation: Implementation, i16: bool) -> Result<Stream, Error> {
		let channels = usize::from(self.encoder.channels);
		let (mut encoder, mapping): (Box<dyn crate::Encode>, _) = match (implementation.libopus(), channels) {
			(Some(library), 3..) => {
				let encoder = library.encoder(&self.encoder)?;
				let mapping = encoder.surround().cloned().ok_or(Error::Internal)?;
				(Box::new(encoder), mapping)
			}
			(_, 3..) => return Err(Error::Unimplemented),
			(_, _) => (
				implementation.encoder(&self.encoder)?,
				Mapping::family0(self.encoder.channels)?,
			),
		};
		let mut packet = vec![0u8; 1275 * 6 * channels];
		let (mut packets, mut final_ranges) = (Vec::new(), Vec::new());
		let (float, fixed) = if i16 {
			(Vec::new(), self.pcm_i16())
		} else {
			(self.pcm(), Vec::new())
		};
		let frames = if i16 { fixed.len() } else { float.len() } / (self.frame * channels);
		for index in 0..frames {
			let range = index * self.frame * channels..(index + 1) * self.frame * channels;
			let len = if i16 {
				encoder.encode_i16(&fixed[range], &mut packet)?
			} else {
				encoder.encode(&float[range], &mut packet)?
			};
			packets.push(packet[..len].to_vec());
			final_ranges.push(encoder.final_range()?);
		}
		Ok(Stream {
			spec: *self,
			packets,
			final_ranges,
			mapping,
		})
	}

	/// The reference stream encoded by scalar C libopus 1.6.1 for decoder comparisons.
	///
	/// The first call encodes all of [`SPECS`] once per process.
	///
	/// # Panics
	///
	/// Panics if any reference fails to encode or this spec is absent from [`SPECS`].
	pub fn reference(&self) -> &'static Stream {
		static STREAMS: OnceLock<Vec<Stream>> = OnceLock::new();
		let streams = STREAMS.get_or_init(|| {
			SPECS
				.iter()
				.map(|spec| {
					spec.encode(Implementation::Libopus(Version::V1_6_1))
						.unwrap_or_else(|err| panic!("C libopus 1.6.1 failed to encode {spec}: {err}"))
				})
				.collect()
		});
		streams
			.iter()
			.find(|stream| stream.spec == *self)
			.expect("only the specs in SPECS have references")
	}
}

/// A deterministic noise source, so every run and implementation sees the same input.
struct Noise(u32);

impl Noise {
	/// Uniform in [-1, 1).
	fn next(&mut self) -> f32 {
		// xorshift32
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 17;
		self.0 ^= self.0 << 5;
		(self.0 >> 8) as f32 / (1 << 23) as f32 - 1.0
	}
}

/// One channel of synthetic audio.
struct Synth {
	source: Source,
	rate: f32,
	/// Samples generated so far.
	index: usize,
	/// Phase of each harmonic or voice, in cycles.
	phases: [f32; 48],
	noise: Noise,
	/// The previous noise sample, for a first-difference high pass.
	last_noise: f32,
	/// Detunes each channel, so stereo and surround channels differ.
	channel: usize,
}

impl Synth {
	fn new(source: Source, channel: usize, rate: f32) -> Self {
		Self {
			source,
			rate,
			index: 0,
			phases: [0.0; 48],
			noise: Noise(0x9e37_79b9 ^ (channel as u32 + 1).wrapping_mul(0x85eb_ca6b)),
			last_noise: 0.0,
			channel,
		}
	}

	fn next(&mut self) -> f32 {
		let t = self.index as f32 / self.rate;
		self.index += 1;
		let noise = self.noise.next();
		let hiss = noise - self.last_noise;
		self.last_noise = noise;
		match self.source {
			Source::Speech => self.speech(t, hiss),
			Source::Music | Source::HardPan | Source::PhaseInvert => self.music(t, hiss),
			Source::Dc => 0.3 + self.music(t, hiss),
			Source::Tone => {
				let phase = &mut self.phases[0];
				*phase = (*phase + 1000.0 * (1.0 + 0.003 * self.channel as f32) / self.rate).fract();
				0.5 * (TAU * *phase).sin()
			}
			Source::Impulse => {
				if (self.index - 1).is_multiple_of(self.rate as usize / 10) {
					0.9
				} else {
					0.0
				}
			}
			Source::Noise => 0.3 * noise,
		}
	}

	/// Syllables of 200 ms: three voiced, then one unvoiced, with silence from 2 to 3 s.
	fn speech(&mut self, t: f32, hiss: f32) -> f32 {
		if (2.0..3.0).contains(&t) {
			return 0.0;
		}
		let syllable = (t / 0.2) as usize;
		let within = t / 0.2 - syllable as f32;
		let envelope = (std::f32::consts::PI * within).sin().powi(2);
		if syllable % 4 == 3 {
			return 0.15 * envelope * hiss;
		}
		let f0 = 110.0 + 30.0 * self.channel as f32 + 40.0 * (TAU * 0.7 * t).sin();
		// Formants glide between vowels, one per syllable.
		let vowel = [(700.0, 1200.0), (300.0, 2300.0), (500.0, 900.0)][syllable % 3];
		let mut sum = 0.0;
		for (k, phase) in self.phases.iter_mut().enumerate() {
			let freq = f0 * (k + 1) as f32;
			if freq > 0.45 * self.rate {
				break;
			}
			*phase = (*phase + freq / self.rate).fract();
			let formant = |center: f32, width: f32| (-((freq - center) / width).powi(2)).exp();
			let weight = formant(vowel.0, 150.0) + 0.7 * formant(vowel.1, 250.0) + 0.3 * formant(2800.0, 400.0);
			sum += weight / (k + 1) as f32 * (TAU * *phase).sin();
		}
		0.3 * envelope * sum + 0.002 * hiss
	}

	/// A chord every half second, voiced a little differently per channel, over a hi-hat.
	fn music(&mut self, t: f32, hiss: f32) -> f32 {
		const CHORDS: [[f32; 3]; 4] = [
			[261.6, 329.6, 392.0],
			[220.0, 261.6, 329.6],
			[174.6, 220.0, 261.6],
			[196.0, 246.9, 293.7],
		];
		let chord = CHORDS[(t / 0.5) as usize % CHORDS.len()];
		let detune = 1.0 + 0.003 * self.channel as f32;
		let vibrato = 1.0 + 0.004 * (TAU * 5.0 * t).sin();
		let mut sum = 0.0;
		for (voice, &root) in chord.iter().enumerate() {
			// A few harmonics each, falling off like a soft sawtooth.
			for harmonic in 1..=6 {
				let freq = root * detune * vibrato * harmonic as f32;
				if freq > 0.45 * self.rate {
					break;
				}
				let phase = &mut self.phases[voice * 6 + harmonic - 1];
				*phase = (*phase + freq / self.rate).fract();
				sum += (TAU * *phase).sin() / harmonic as f32;
			}
		}
		let beat = (t / 0.25).fract();
		let hat = (-beat * 40.0).exp() * hiss;
		0.12 * sum + 0.2 * hat
	}
}
