//! Opus stream framing and channel layout, from libopus 1.6.1's multistream decoder.
//! Copyright (c) 2011 Xiph.Org Foundation and Gregory Maxwell.

use super::Error;
use super::celt;
use super::decoder::Stream;
use super::packet::{Packet, SampleRate};

/// How a multistream packet's Opus streams map to output channels (RFC 7845 §5.1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
	/// Opus streams in each packet.
	pub streams: u8,
	/// How many of those streams are stereo; they come first.
	pub coupled: u8,
	/// For each output channel, the decoded channel it takes: the left and right
	/// of each coupled stream, then each mono stream. 255 is silence.
	pub table: Vec<u8>,
}

impl Mapping {
	/// A mono or stereo stream (channel mapping family 0): one stream, coupled when stereo.
	pub fn family0(channels: u8) -> Result<Self, Error> {
		match channels {
			1 => Ok(Self {
				streams: 1,
				coupled: 0,
				table: vec![0],
			}),
			2 => Ok(Self {
				streams: 1,
				coupled: 1,
				table: vec![0, 1],
			}),
			_ => Err(Error::BadArg),
		}
	}
}

/// An Opus decoder for any channel mapping, mono and stereo included.
pub struct Decoder {
	rate: SampleRate,
	streams: Vec<Stream>,
	table: Vec<u8>,
	/// One stream's PCM, sized for the longest packet.
	scratch: Vec<f32>,
}

impl Decoder {
	/// Decode `mapping` to its channels at `sample_rate`, which is 8, 12, 16, 24, or 48 kHz.
	pub fn new(sample_rate: u32, mapping: &Mapping) -> Result<Self, Error> {
		let rate = SampleRate::try_from(sample_rate)?;
		let streams = usize::from(mapping.streams);
		let coupled = usize::from(mapping.coupled);
		let decoded_channels = streams + coupled;
		if !(1..=255).contains(&mapping.table.len())
			|| streams == 0
			|| coupled > streams
			|| decoded_channels > 255
			|| mapping
				.table
				.iter()
				.any(|&channel| channel != 255 && usize::from(channel) >= decoded_channels)
		{
			return Err(Error::BadArg);
		}
		let mut decoders = Vec::new();
		decoders.try_reserve_exact(streams).map_err(|_| Error::AllocFail)?;
		for index in 0..streams {
			decoders.push(Stream::new(rate, if index < coupled { 2 } else { 1 })?);
		}
		// One stream's samples of the longest packet, 120 ms, so no decode allocates.
		let mut scratch = Vec::new();
		let scratch_len = rate as usize * 3 / 25 * if coupled > 0 { 2 } else { 1 };
		scratch.try_reserve_exact(scratch_len).map_err(|_| Error::AllocFail)?;
		scratch.resize(scratch_len, 0.0);
		Ok(Self {
			rate,
			streams: decoders,
			table: mapping.table.clone(),
			scratch,
		})
	}

	/// Scale the output by `gain` in Q7.8 dB (1/256 dB), as an OpusHead's output gain is.
	/// Resets keep it.
	pub fn set_gain(&mut self, gain: i16) -> Result<(), Error> {
		let scale = if gain == 0 {
			1.0
		} else {
			celt::exp2(6.488_141e-4 * f32::from(gain))
		};
		for stream in &mut self.streams {
			stream.gain = scale;
		}
		Ok(())
	}

	/// Decode `packet` into interleaved `pcm`, returning the samples per channel written.
	///
	/// An empty `packet` was lost: the decoder conceals as many samples per channel
	/// as `pcm` holds, a multiple of 2.5 ms, but at most 120 ms per call, so a longer
	/// gap takes several calls, each advancing by the count returned. Otherwise
	/// `pcm` must hold the whole packet, up to 120 ms.
	pub fn decode_float(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		let channels = self.table.len();
		let capacity = pcm.len() / channels;
		i32::try_from(packet.len()).map_err(|_| Error::BadArg)?;
		i32::try_from(capacity).map_err(|_| Error::BadArg)?;
		let rate = self.rate as usize;
		let capacity = capacity.min(rate * 3 / 25);
		if capacity == 0 {
			return Err(Error::BadArg);
		}

		if packet.is_empty() {
			if !capacity.is_multiple_of(rate / 400) {
				return Err(Error::BadArg);
			}
			return self.decode_streams((0..self.streams.len()).map(|_| Ok(None)), capacity, pcm);
		}
		if self.streams.len() == 1 {
			let parsed = Packet::parse(packet)?;
			let samples = parsed.samples(self.rate);
			if samples > capacity {
				return Err(Error::BufferTooSmall);
			}
			return self.decode_streams(std::iter::once(Ok(Some(parsed))), samples, pcm);
		}

		// Validate every elementary packet and their common duration before decoding any, then
		// parse them again to decode, which costs less than keeping them.
		let mut samples = 0;
		for (index, parsed) in elementary(packet, self.streams.len()).enumerate() {
			let duration = parsed?.samples(self.rate);
			if index != 0 && duration != samples {
				return Err(Error::InvalidPacket);
			}
			samples = duration;
		}
		if samples > capacity {
			return Err(Error::BufferTooSmall);
		}
		self.decode_streams(
			elementary(packet, self.streams.len()).map(|parsed| parsed.map(Some)),
			samples,
			pcm,
		)
	}

	/// Decode each stream's packet, or conceal it when `None`, into its channels of `pcm`.
	fn decode_streams<'a>(
		&mut self,
		packets: impl Iterator<Item = Result<Option<Packet<'a>>, Error>>,
		samples: usize,
		pcm: &mut [f32],
	) -> Result<usize, Error> {
		let channels = self.table.len();
		let pcm = &mut pcm[..samples * channels];
		let mut first = 0;
		for (stream, packet) in self.streams.iter_mut().zip(packets) {
			let end = first + stream.channels;
			let scratch = &mut self.scratch[..samples * stream.channels];
			stream.decode(packet?.as_ref(), scratch)?;
			for (channel, &source) in self.table.iter().enumerate() {
				let source = usize::from(source);
				if (first..end).contains(&source) {
					let source = source - first;
					for (out, input) in pcm
						.chunks_exact_mut(channels)
						.zip(scratch.chunks_exact(stream.channels))
					{
						out[channel] = input[source];
					}
				}
			}
			first = end;
		}
		for (channel, &source) in self.table.iter().enumerate() {
			if source == 255 {
				for out in pcm.chunks_exact_mut(channels) {
					out[channel] = 0.0;
				}
			}
		}
		Ok(samples)
	}

	/// The XOR of every stream's range coder state after the last packet, as
	/// `OPUS_GET_FINAL_RANGE` reports it, or 0 when that packet was concealed. An encoder reports
	/// the same value for the packets it codes, so a mismatch shows the two disagree.
	pub fn final_range(&self) -> u32 {
		self.streams
			.iter()
			.fold(0, |range, stream| range ^ stream.final_range())
	}

	/// Forget all history, as if newly created, keeping the gain.
	pub fn reset(&mut self) -> Result<(), Error> {
		for stream in &mut self.streams {
			stream.reset();
		}
		Ok(())
	}
}

/// The `streams` elementary packets of a multistream `packet`: each self-delimited but the last.
fn elementary(packet: &[u8], streams: usize) -> impl Iterator<Item = Result<Packet<'_>, Error>> {
	let mut rest = packet;
	(0..streams).map(move |index| {
		let parsed = if index + 1 == streams {
			Packet::parse(rest)?
		} else {
			Packet::parse_self_delimited(rest)?
		};
		rest = &rest[parsed.packet_bytes()..];
		Ok(parsed)
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rejects_bad_arguments() {
		assert_eq!(Mapping::family0(3).err(), Some(Error::BadArg));
		// More coupled streams than streams.
		let mapping = Mapping {
			streams: 1,
			coupled: 2,
			table: vec![0, 1],
		};
		assert_eq!(Decoder::new(48_000, &mapping).err(), Some(Error::BadArg));

		let mut decoder = Decoder::new(48_000, &Mapping::family0(2).unwrap()).unwrap();
		assert_eq!(
			decoder.decode_float(&[0xff; 3], &mut [0.0; 5760 * 2]),
			Err(Error::InvalidPacket)
		);
		// A loss conceals as much as `pcm` holds, up to 120 ms.
		let mut long = [0.0f32; 9600 * 2];
		assert_eq!(decoder.decode_float(&[], &mut long).unwrap(), 5760);
	}
}
