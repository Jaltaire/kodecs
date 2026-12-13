//! Encoding raw frames, and checking that every decoder decodes the result to the encoder's own
//! reconstruction, bit for bit.

use std::ops::Range;

use crate::{Decoder, Error, Picture, Result, source::Frame};

/// An H.264 encoder fed one frame at a time.
///
/// The calls follow the same send and receive model as [`Decoder`]: after each
/// [`send`](Self::send), [`receive`](Self::receive) until it returns `None`; after
/// [`flush`](Self::flush), receive what the encoder still held. An encoder may hand out an access
/// unit in several chunks, as its bytes become final, so a caller sees its first byte early.
pub trait Encoder {
	/// Encodes one frame, requesting an IDR picture when `key` is set and tagging it with the frame's `id`.
	fn send(&mut self, frame: &Picture<'_>, key: bool) -> Result<()>;

	/// Ends the stream, so the encoder releases every access unit it holds.
	fn flush(&mut self) -> Result<()>;

	/// The next chunk of Annex B bytes, in decoding order, if one is ready.
	fn receive(&mut self) -> Result<Option<Chunk<'_>>>;
}

/// Matched streams without B frames or lookahead. The first picture and any further
/// key requests are IDRs, with P pictures between them unless every picture is intra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
	/// Luma width in pixels.
	pub width: usize,
	/// Luma height in pixels.
	pub height: usize,
	/// Frames per second, as a numerator and denominator.
	pub fps: (u32, u32),
	/// How the encoder spends bits.
	pub rate: Rate,
	/// Whether to code every picture intra regardless of key requests.
	pub intra: bool,
	/// Threads the encoder may use.
	pub threads: usize,
}

/// How an encoder spends bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rate {
	/// A target bitrate in bits per second, with a rate buffer one frame long where the encoder
	/// has one.
	Bitrate(u32),
	/// Every macroblock at this QP, without rate control.
	Qp(u8),
}

/// Part or all of an access unit, borrowed from the encoder that output it.
#[derive(Debug)]
pub struct Chunk<'a> {
	/// The `id` of the frame this access unit codes.
	pub id: u64,
	/// The bytes, which continue the access unit's earlier chunks.
	pub data: &'a [u8],
	/// Whether this chunk ends the access unit.
	pub last: bool,
	/// With the last chunk, the picture a decoder must output for this access unit, if the
	/// encoder exposes its reconstruction.
	pub reconstruction: Option<Picture<'a>>,
}

/// A stream an [`Encoder`] output.
#[derive(Debug, Clone, Default)]
pub struct Encoded {
	/// Every access unit's bytes, in decoding order.
	pub stream: Vec<u8>,
	/// Each access unit's range of [`stream`](Self::stream), in decoding order, the `n`th coding
	/// frame `n`.
	pub units: Vec<Range<usize>>,
	/// Every frame's reconstruction, by id, if the encoder exposed it for every access unit.
	pub reconstruction: Option<Vec<Frame>>,
}

impl Encoded {
	/// Access unit `index`'s bytes.
	pub fn unit(&self, index: usize) -> &[u8] {
		&self.stream[self.units[index].clone()]
	}
}

/// Encodes (frame, key-frame request) pairs, tagged `0..`, in order, and collects the stream.
///
/// Fails when the encoder outputs access units out of order, starts one before ending the last,
/// or outputs a different number of them than it took frames, since an encoder without B-frames,
/// as a live one is, codes each frame in its own access unit as it arrives.
pub fn encode<'a>(
	encoder: &mut dyn Encoder,
	frames: impl ExactSizeIterator<Item = (&'a Frame, bool)>,
) -> Result<Encoded> {
	let count = frames.len();
	let mut encoded = Encoded {
		reconstruction: Some(Vec::with_capacity(count)),
		..Default::default()
	};
	let mut start = None;
	let mut drain = |encoder: &mut dyn Encoder, encoded: &mut Encoded| -> Result<()> {
		while let Some(chunk) = encoder.receive()? {
			let index = encoded.units.len();
			if chunk.id != index as u64 {
				return Err(order(format!(
					"a chunk of frame {} where frame {index} was next",
					chunk.id
				)));
			}
			let at = *start.get_or_insert(encoded.stream.len());
			encoded.stream.extend_from_slice(chunk.data);
			if !chunk.last {
				continue;
			}
			encoded.units.push(at..encoded.stream.len());
			start = None;
			match (chunk.reconstruction, &mut encoded.reconstruction) {
				(Some(picture), Some(frames)) => frames.push(Frame::copy(&picture)),
				(None, reconstruction) => *reconstruction = None,
				(Some(_), None) => {}
			}
		}
		Ok(())
	};
	for (id, (frame, key)) in frames.enumerate() {
		encoder.send(&frame.picture(id as u64), key)?;
		drain(encoder, &mut encoded)?;
	}
	encoder.flush()?;
	drain(encoder, &mut encoded)?;
	if start.is_some() {
		return Err(order("an access unit without its last chunk".into()));
	}
	if encoded.units.len() != count {
		return Err(Error::Count {
			decoded: encoded.units.len(),
			expected: count,
		});
	}
	Ok(encoded)
}

fn order(detail: String) -> Error {
	Error::Unsupported(format!("encoder output {detail}"))
}

/// Decodes `encoded` with `decoder`, an access unit at a time, and returns every picture, failing
/// unless each comes out in order, one for each access unit.
pub fn decode(encoded: &Encoded, decoder: &mut dyn Decoder) -> Result<Vec<Frame>> {
	let mut frames = Vec::with_capacity(encoded.units.len());
	let receive = |decoder: &mut dyn Decoder, frames: &mut Vec<Frame>| -> Result<()> {
		while let Some(picture) = decoder.receive()? {
			if picture.id != frames.len() as u64 {
				return Err(Error::Mismatch {
					picture: frames.len(),
					detail: format!("output access unit {}'s picture in its place", picture.id),
				});
			}
			frames.push(Frame::copy(&picture));
		}
		Ok(())
	};
	for index in 0..encoded.units.len() {
		decoder.send(encoded.unit(index), index as u64)?;
		receive(decoder, &mut frames)?;
	}
	decoder.flush()?;
	receive(decoder, &mut frames)?;
	if frames.len() != encoded.units.len() {
		return Err(Error::Count {
			decoded: frames.len(),
			expected: encoded.units.len(),
		});
	}
	Ok(frames)
}

/// Fails on the first frame of `got` that differs from `want`'s, bit for bit.
pub fn compare(want: &[Frame], got: &[Frame]) -> Result<()> {
	for (index, (want, got)) in want.iter().zip(got).enumerate() {
		if (want.width, want.height) != (got.width, got.height) {
			return Err(Error::Mismatch {
				picture: index,
				detail: format!(
					"{}x{} where {}x{} was expected",
					got.width, got.height, want.width, want.height
				),
			});
		}
		for plane in 0..3 {
			let width = if plane == 0 { want.width } else { want.width.div_ceil(2) };
			if let Some(at) = want.plane(plane).iter().zip(got.plane(plane)).position(|(a, b)| a != b) {
				return Err(Error::Mismatch {
					picture: index,
					detail: format!(
						"plane {plane} first differs at ({}, {}): {} where {} was expected",
						at % width,
						at / width,
						got.plane(plane)[at],
						want.plane(plane)[at]
					),
				});
			}
		}
	}
	if want.len() != got.len() {
		return Err(Error::Count {
			decoded: got.len(),
			expected: want.len(),
		});
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn frames() -> Vec<Frame> {
		(0..5u8)
			.map(|n| Frame {
				width: 2,
				height: 2,
				data: vec![n; 6],
			})
			.collect()
	}

	#[test]
	fn compare_finds_a_changed_sample() {
		let want = frames();
		compare(&want, &want).unwrap();
		let mut got = want.clone();
		got[3].data[5] ^= 1;
		let err = compare(&want, &got).unwrap_err();
		assert!(matches!(err, Error::Mismatch { picture: 3, .. }), "{err}");
		got.truncate(2);
		assert!(matches!(
			compare(&want, &got),
			Err(Error::Count {
				decoded: 2,
				expected: 5
			})
		));
	}
}
