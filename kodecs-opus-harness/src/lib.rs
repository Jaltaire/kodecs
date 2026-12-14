//! Checks Opus implementations against C libopus, bit for bit or within SIMD's rounding, by
//! each one's [`Oracle`].
//!
//! Every implementation sits behind the same [`Decode`] and [`Encode`] traits, built from an
//! [`Implementation`], either kodecs-opus or C libopus. [`stream`] generates test streams,
//! including surround encoded by C libopus. [`decode`] applies the same [`Pattern`] of loss
//! or resets to each decoder so their output compares sample for sample.
//!
//! C libopus loads at runtime from the shared libraries the build script compiles (see
//! [`libopus`]), so several releases can share one process.

pub mod libopus;
pub mod stream;
pub mod vectors;

#[cfg(feature = "fuzz")]
pub mod fuzz;

use std::fmt;

pub use kodecs_opus::{Application, Error, Mapping, Signal};

/// Samples per channel in the longest Opus packet, 120 ms at 48 kHz.
pub const MAX_FRAME: usize = 5760;

/// A decoder, as moq-audio drives one.
pub trait Decode {
	/// Decode `packet` into interleaved `pcm`, returning the samples per channel written.
	///
	/// An empty `packet` was lost, and conceals as many samples as `pcm` holds.
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error>;

	/// Decode `packet` into interleaved 16-bit `pcm` as `opus_multistream_decode` does, soft
	/// clipping before converting, returning the samples per channel written.
	fn decode_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error>;

	/// Forget all history, keeping the gain.
	fn reset(&mut self) -> Result<(), Error>;

	/// Scale the output by `gain` in Q7.8 dB from the next decode on (`OPUS_SET_GAIN`).
	fn set_gain(&mut self, gain: i16) -> Result<(), Error>;

	/// The range coder's state after the last packet (`OPUS_GET_FINAL_RANGE`), which matches
	/// the encoder's for that packet, or 0 when the packet was concealed.
	fn final_range(&self) -> Result<u32, Error>;
}

/// An encoder, as moq-audio drives one.
pub trait Encode {
	/// Encode one frame of interleaved `pcm` into `packet`, returning its length.
	fn encode(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error>;

	/// Encode one frame of interleaved 16-bit `pcm` into `packet` as `opus_encode` does,
	/// returning its length.
	fn encode_i16(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error>;

	/// Forget all history, keeping every setting.
	fn reset(&mut self) -> Result<(), Error>;

	/// Target `bitrate` bits per second from the next frame on.
	fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error>;

	/// Hint what the input is, from the next frame on.
	fn set_signal(&mut self, signal: Signal) -> Result<(), Error>;

	/// Turn discontinuous transmission on or off from the next frame on.
	fn set_dtx(&mut self, dtx: bool) -> Result<(), Error>;

	/// The bitrate the encoder targets (`OPUS_GET_BITRATE`).
	fn bitrate(&self) -> Result<u32, Error>;

	/// Whether the last packet was discontinuous transmission (`OPUS_GET_IN_DTX`).
	fn in_dtx(&self) -> Result<bool, Error>;

	/// Samples per channel the encoder delays its input by (`OPUS_GET_LOOKAHEAD`).
	fn lookahead(&self) -> Result<usize, Error>;

	/// The range coder's state after the last packet (`OPUS_GET_FINAL_RANGE`), or 0 when it
	/// carries no coded frame.
	fn final_range(&self) -> Result<u32, Error>;
}

/// What a decoder outputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderConfig {
	/// Output samples per second per channel.
	pub sample_rate: u32,
	/// Assignment of decoded streams to output channels.
	pub mapping: Mapping,
	/// Output gain in Q7.8 dB, as an OpusHead carries it.
	pub gain: i16,
}

/// Input format and initial encoder settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderConfig {
	/// Input samples per second per channel.
	pub sample_rate: u32,
	/// 1 or 2, or more for a family 1 surround stream, which only C libopus encodes here.
	pub channels: u8,
	/// Tuning fixed when the encoder opens.
	pub application: Application,
	/// Hint about the input for the encoder's mode selection.
	pub signal: Signal,
	/// Whether to enable discontinuous transmission during silence.
	pub dtx: bool,
	/// Bits per second, for the whole stream.
	pub bitrate: u32,
}

/// A C libopus release this harness loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Version {
	/// The release kodecs-opus ports.
	V1_6_1,
}

impl fmt::Display for Version {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.write_str(match self {
			Self::V1_6_1 => "1.6.1",
		})
	}
}

/// An Opus implementation under test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Implementation {
	/// Safe Rust libopus 1.6.1, with SIMD kernels where the CPU has them.
	KodecsOpus,
	/// kodecs-opus with every kernel on the target's baseline instruction set
	/// ([`kodecs_opus::scalar`]), the tier that matches C libopus without SIMD by construction.
	KodecsOpusScalar,
	/// C libopus itself, without SIMD, which kodecs-opus matches bit for bit.
	Libopus(Version),
	/// C libopus with SIMD and runtime CPU detection, as it ships, whose float kernels round
	/// differently: [`Oracle::Close`]. Built only on targets whose SIMD defaults the build
	/// script knows.
	#[cfg(libopus_simd)]
	LibopusSimd(Version),
}

impl Implementation {
	/// Every implementation, references included.
	pub const ALL: &[Self] = &[
		Self::KodecsOpus,
		Self::KodecsOpusScalar,
		Self::Libopus(Version::V1_6_1),
		#[cfg(libopus_simd)]
		Self::LibopusSimd(Version::V1_6_1),
	];

	/// The kodecs-opus tiers that match C libopus without SIMD bit for bit, which every
	/// differential suite checks: both, until a SIMD kernel rounds differently (such as one
	/// that fuses multiply-adds) and moves [`Self::KodecsOpus`] to [`Oracle::Close`].
	pub const EXACT: &[Self] = &[Self::KodecsOpus, Self::KodecsOpusScalar];

	/// Every implementation the stream and vector suites check against C libopus without SIMD,
	/// each by its [`Oracle`]: both kodecs-opus tiers, and C libopus with SIMD, whose rounding
	/// shows the [`Oracle::Close`] bounds hold for real SIMD.
	pub const CHECKED: &[Self] = &[
		Self::KodecsOpus,
		Self::KodecsOpusScalar,
		#[cfg(libopus_simd)]
		Self::LibopusSimd(Version::V1_6_1),
	];

	/// How closely this implementation matches C libopus without SIMD.
	pub fn oracle(self) -> Oracle {
		if matches!(self, Self::Libopus(_)) || Self::EXACT.contains(&self) {
			Oracle::Exact
		} else {
			Oracle::Close
		}
	}

	/// The C library this implementation is, if it is one.
	pub fn libopus(self) -> Option<&'static libopus::Library> {
		match self {
			Self::KodecsOpus | Self::KodecsOpusScalar => None,
			Self::Libopus(version) => Some(libopus::Library::load(version, libopus::Build::Scalar)),
			#[cfg(libopus_simd)]
			Self::LibopusSimd(version) => Some(libopus::Library::load(version, libopus::Build::Simd)),
		}
	}

	/// A decoder for `config`.
	pub fn decoder(self, config: &DecoderConfig) -> Result<Box<dyn Decode>, Error> {
		if let Some(library) = self.libopus() {
			return Ok(Box::new(library.decoder(config)?));
		}
		let scalar = self == Self::KodecsOpusScalar;
		let inner = tier(scalar, || {
			let mut decoder = kodecs_opus::Decoder::new(config.sample_rate, &config.mapping)?;
			decoder.set_gain(config.gain)?;
			Ok(decoder)
		})?;
		Ok(Box::new(KodecsDecoder { inner, scalar }))
	}

	/// An encoder for `config`.
	pub fn encoder(self, config: &EncoderConfig) -> Result<Box<dyn Encode>, Error> {
		if let Some(library) = self.libopus() {
			return Ok(Box::new(library.encoder(config)?));
		}
		let scalar = self == Self::KodecsOpusScalar;
		let inner = tier(scalar, || {
			let mut encoder = kodecs_opus::Encoder::new(config.sample_rate, config.channels, config.application)?;
			encoder.set_bitrate(config.bitrate)?;
			encoder.set_signal(config.signal)?;
			encoder.set_dtx(config.dtx)?;
			Ok(encoder)
		})?;
		Ok(Box::new(KodecsEncoder { inner, scalar }))
	}
}

impl fmt::Display for Implementation {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			Self::KodecsOpus => f.write_str("kodecs-opus"),
			Self::KodecsOpusScalar => f.write_str("kodecs-opus-scalar"),
			Self::Libopus(version) => write!(f, "libopus-{version}"),
			#[cfg(libopus_simd)]
			Self::LibopusSimd(version) => write!(f, "libopus-{version}-simd"),
		}
	}
}

/// Run `f` on the scalar tier when `scalar`, else as the CPU allows.
fn tier<R>(scalar: bool, f: impl FnOnce() -> R) -> R {
	if scalar { kodecs_opus::scalar(f) } else { f() }
}

struct KodecsDecoder {
	inner: kodecs_opus::Decoder,
	scalar: bool,
}

impl Decode for KodecsDecoder {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		tier(self.scalar, || self.inner.decode_float(packet, pcm))
	}

	fn decode_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		tier(self.scalar, || self.inner.decode(packet, pcm))
	}

	fn reset(&mut self) -> Result<(), Error> {
		tier(self.scalar, || self.inner.reset())
	}

	fn set_gain(&mut self, gain: i16) -> Result<(), Error> {
		self.inner.set_gain(gain)
	}

	fn final_range(&self) -> Result<u32, Error> {
		Ok(self.inner.final_range())
	}
}

struct KodecsEncoder {
	inner: kodecs_opus::Encoder,
	scalar: bool,
}

impl Encode for KodecsEncoder {
	fn encode(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error> {
		tier(self.scalar, || self.inner.encode_float(pcm, packet))
	}

	fn encode_i16(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error> {
		tier(self.scalar, || self.inner.encode(pcm, packet))
	}

	fn reset(&mut self) -> Result<(), Error> {
		tier(self.scalar, || self.inner.reset())
	}

	fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
		self.inner.set_bitrate(bitrate)
	}

	fn set_signal(&mut self, signal: Signal) -> Result<(), Error> {
		self.inner.set_signal(signal)
	}

	fn set_dtx(&mut self, dtx: bool) -> Result<(), Error> {
		self.inner.set_dtx(dtx)
	}

	fn bitrate(&self) -> Result<u32, Error> {
		self.inner.bitrate()
	}

	fn in_dtx(&self) -> Result<bool, Error> {
		self.inner.in_dtx()
	}

	fn lookahead(&self) -> Result<usize, Error> {
		self.inner.lookahead()
	}

	fn final_range(&self) -> Result<u32, Error> {
		Ok(self.inner.final_range())
	}
}

/// How closely an implementation must match C libopus 1.6.1 without SIMD, the reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Oracle {
	/// Bit for bit: every sample, packet, and final range.
	Exact,
	/// Within SIMD's rounding: final ranges match exactly, decodes reach [`Oracle::MIN_SNR`]
	/// dB ([`Oracle::MIN_CONCEALED_SNR`] where packets were concealed), and encodes are
	/// packets C libopus decodes, at the reference's bitrate and close to its output.
	///
	/// The bounds sit below what C libopus's own SIMD build reaches against its scalar one
	/// (`Implementation::LibopusSimd`, which the suites check alongside): above 132 dB
	/// decoding streams and 141 dB decoding RFC 8251's vectors, 20 dB concealing, whose pitch
	/// search makes discrete choices from rounded correlations, and above 32 dB between the
	/// decodes of its encodes, whose rate and mode decisions diverge in the same way.
	Close,
}

impl Oracle {
	/// The least SNR, in dB, of a close decode against the reference's.
	pub const MIN_SNR: f64 = 120.0;
	/// The least SNR, in dB, of a close decode that concealed lost packets.
	pub const MIN_CONCEALED_SNR: f64 = 15.0;
	/// The least SNR, in dB, between the decodes of a close encode and the reference's.
	pub const MIN_ENCODE_SNR: f64 = 25.0;
	/// The most a close encode's size may stray from the reference's, as a fraction.
	pub const MAX_SIZE_RATIO: f64 = 0.01;

	/// Whether a decode that differs from the reference's by `diff` passes, `concealed` when
	/// it concealed lost packets after decoding others.
	pub fn accepts(self, diff: &Diff, concealed: bool) -> bool {
		match self {
			Self::Exact => diff.exact(),
			Self::Close if concealed => diff.snr >= Self::MIN_CONCEALED_SNR,
			Self::Close => diff.snr >= Self::MIN_SNR,
		}
	}
}

/// What happens to a stream on its way to the decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pattern {
	/// Every packet arrives.
	Clean,
	/// Isolated packets go missing.
	Single,
	/// Runs of 6 packets go missing.
	Burst,
	/// One run of 10 packets goes missing.
	Long,
	/// The decoder resets halfway, as moq-audio's does on a discontinuity.
	Reset,
	/// The first 3 packets go missing, before the decoder has decoded anything.
	Lead,
}

impl Pattern {
	/// All delivery patterns, including the clean reference.
	pub const ALL: [Self; 6] = [
		Self::Clean,
		Self::Single,
		Self::Burst,
		Self::Long,
		Self::Reset,
		Self::Lead,
	];

	/// Whether the decoder conceals a lost packet after decoding others, extrapolating from
	/// what they held.
	pub fn conceals(self) -> bool {
		matches!(self, Self::Single | Self::Burst | Self::Long)
	}

	/// Whether the packet at `index` is lost.
	pub fn lost(self, index: usize) -> bool {
		match self {
			Self::Clean | Self::Reset => false,
			Self::Single => index % 9 == 4,
			Self::Burst => (20..26).contains(&index) || (60..66).contains(&index),
			Self::Long => (30..40).contains(&index),
			Self::Lead => index < 3,
		}
	}
}

impl fmt::Display for Pattern {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.write_str(match self {
			Self::Clean => "clean",
			Self::Single => "single",
			Self::Burst => "burst",
			Self::Long => "long",
			Self::Reset => "reset",
			Self::Lead => "lead",
		})
	}
}

/// Decode `packets` through `decoder`, configured as `config`, under `pattern`, as moq-audio
/// does, returning the interleaved output.
///
/// A lost packet conceals as many samples as the last packet that decoded held, or, before any
/// packet decoded, as many as the lost packet spans, which moq-audio knows from timestamps.
pub fn decode(
	decoder: &mut dyn Decode,
	config: &DecoderConfig,
	packets: &[Vec<u8>],
	pattern: Pattern,
) -> Result<Vec<f32>, Error> {
	let channels = config.mapping.table.len();
	let mut out = Vec::new();
	let mut pcm = vec![0.0; MAX_FRAME * channels];
	let mut last = None;
	for (index, packet) in packets.iter().enumerate() {
		if pattern == Pattern::Reset && index == packets.len() / 2 {
			decoder.reset()?;
			last = None;
		}
		let samples = if pattern.lost(index) {
			let span = match last {
				Some(last) => last,
				None => duration(packet, config.sample_rate).ok_or(Error::InvalidPacket)?,
			};
			decoder.decode(&[], &mut pcm[..span * channels])?
		} else {
			let samples = decoder.decode(packet, &mut pcm)?;
			last = Some(samples);
			samples
		};
		out.extend_from_slice(&pcm[..samples * channels]);
	}
	Ok(out)
}

/// [`decode`] through [`Decode::decode_i16`], returning the interleaved 16-bit output.
pub fn decode_i16(
	decoder: &mut dyn Decode,
	config: &DecoderConfig,
	packets: &[Vec<u8>],
	pattern: Pattern,
) -> Result<Vec<i16>, Error> {
	let channels = config.mapping.table.len();
	let mut out = Vec::new();
	let mut pcm = vec![0; MAX_FRAME * channels];
	let mut last = None;
	for (index, packet) in packets.iter().enumerate() {
		if pattern == Pattern::Reset && index == packets.len() / 2 {
			decoder.reset()?;
			last = None;
		}
		let samples = if pattern.lost(index) {
			let span = match last {
				Some(last) => last,
				None => duration(packet, config.sample_rate).ok_or(Error::InvalidPacket)?,
			};
			decoder.decode_i16(&[], &mut pcm[..span * channels])?
		} else {
			let samples = decoder.decode_i16(packet, &mut pcm)?;
			last = Some(samples);
			samples
		};
		out.extend_from_slice(&pcm[..samples * channels]);
	}
	Ok(out)
}

/// Samples per channel `packet` spans at `sample_rate`, from its first stream's TOC byte and
/// frame count (RFC 6716 §3.2), which every stream of a multistream packet shares.
fn duration(packet: &[u8], sample_rate: u32) -> Option<usize> {
	let frames = match packet.first()? & 3 {
		0 => 1,
		1 | 2 => 2,
		_ => usize::from(packet.get(1)? & 0x3f),
	};
	Some(kodecs_opus::packet::samples_per_frame(packet, sample_rate)? * frames)
}

/// How two decodes of the same stream differ.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Diff {
	/// Samples whose bits differ, counting any length mismatch as differing.
	pub differing: usize,
	/// The index of the first differing sample.
	pub first: Option<usize>,
	/// The largest absolute difference.
	pub max: f32,
	/// The signal to noise ratio in dB of `actual` against `expected`, infinite when equal.
	/// Samples one has past the other's end count as noise.
	pub snr: f64,
}

impl Diff {
	/// Compare `actual` against `expected`.
	pub fn new(expected: &[f32], actual: &[f32]) -> Self {
		let mut diff = Self {
			differing: expected.len().abs_diff(actual.len()),
			..Self::default()
		};
		let (mut signal, mut noise) = (0.0f64, 0.0f64);
		for (index, (&e, &a)) in expected.iter().zip(actual).enumerate() {
			signal += f64::from(e) * f64::from(e);
			noise += (f64::from(e) - f64::from(a)).powi(2);
			if e.to_bits() != a.to_bits() {
				diff.differing += 1;
				diff.first.get_or_insert(index);
				diff.max = diff.max.max((e - a).abs());
			}
		}
		let common = expected.len().min(actual.len());
		for &e in &expected[common..] {
			signal += f64::from(e) * f64::from(e);
			noise += f64::from(e) * f64::from(e);
		}
		for &a in &actual[common..] {
			noise += f64::from(a) * f64::from(a);
		}
		if diff.differing > 0 && diff.first.is_none() {
			diff.first = Some(common);
		}
		diff.snr = if noise == 0.0 {
			f64::INFINITY
		} else {
			10.0 * (signal / noise).log10()
		};
		diff
	}

	/// Whether the two are bit for bit equal.
	pub fn exact(&self) -> bool {
		self.differing == 0
	}
}

impl fmt::Display for Diff {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self.first {
			None => f.write_str("exact"),
			Some(first) => write!(
				f,
				"{} samples differ from {first}, max {:.3e}, SNR {:.1} dB",
				self.differing, self.max, self.snr
			),
		}
	}
}
