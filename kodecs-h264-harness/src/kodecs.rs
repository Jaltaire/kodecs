//! kodecs-h264's own decoder behind [`Decoder`], and its encoder behind
//! [`Encoder`](crate::Encoder).

use kodecs_h264::{PlaneRef, split_annex_b};

use crate::encode::{Chunk, Rate, Settings};
use crate::{Decoder, Error, Picture, Plane, Result};

/// kodecs-h264's decoder.
#[derive(Default)]
pub struct Kodecs {
	decoder: kodecs_h264::Decoder,
	/// The size of the pieces [`Decoder::send`] feeds each access unit in, if not whole units.
	packet: Option<usize>,
}

/// What [`Kodecs::send_packets`] reports as it feeds an access unit.
pub enum Packet<'a> {
	/// The access unit's last piece is next.
	Last,
	/// A picture ready for output.
	Picture(Picture<'a>),
}

impl From<kodecs_h264::Decoder> for Kodecs {
	/// Wraps `decoder`, such as one running a chosen kernel set, fed whole access units.
	fn from(decoder: kodecs_h264::Decoder) -> Self {
		Self { decoder, packet: None }
	}
}

impl Kodecs {
	/// A decoder that has seen no parameter sets.
	pub fn new() -> Self {
		Self::default()
	}

	/// A decoder fed each access unit in `size`-byte pieces, as packets off a network arrive.
	pub fn packets(size: usize) -> Self {
		Self {
			packet: Some(size.max(1)),
			..Self::default()
		}
	}

	/// Feeds an Annex B access unit in `size`-byte pieces, as packets off a network arrive,
	/// decoding every macroblock each completes. `each` hears just before the last piece, and of
	/// each picture as it is ready, between pieces. Returns the first error of the access unit's
	/// NAL units, after the rest decode.
	pub fn send_packets(&mut self, au: &[u8], id: u64, size: usize, mut each: impl FnMut(Packet<'_>)) -> Result<()> {
		self.feed(au, id, size, Some(&mut each))
	}

	/// Feeds an Annex B access unit in `size`-byte pieces, giving `each` what
	/// [`send_packets`](Self::send_packets) does, or leaving the pictures for
	/// [`Decoder::receive`] without it.
	fn feed(&mut self, au: &[u8], id: u64, size: usize, mut each: Option<&mut dyn FnMut(Packet<'_>)>) -> Result<()> {
		let size = size.max(1);
		let count = au.len().div_ceil(size).max(1);
		// An empty access unit is one empty packet, still its last.
		let mut packets = au.chunks(size).chain(au.is_empty().then_some(&[][..])).enumerate();
		// Takes the next packet, telling `each` first if it is the last.
		let mut next = |each: &mut Option<&mut dyn FnMut(Packet<'_>)>| {
			let (index, packet) = packets.next()?;
			if index + 1 == count
				&& let Some(each) = each
			{
				each(Packet::Last);
			}
			Some(packet)
		};
		// The zero bytes held back, which may open a start code or trail a unit.
		let mut zeros = 0;
		let mut packet: &[u8] = &[];
		// Bytes before the first start code belong to no unit.
		'start: loop {
			while let Some((&byte, rest)) = packet.split_first() {
				packet = rest;
				match byte {
					0 => zeros += 1,
					1 if zeros >= 2 => {
						zeros = 0;
						break 'start;
					}
					_ => zeros = 0,
				}
			}
			match next(&mut each) {
				Some(more) => packet = more,
				None => return Ok(()),
			}
		}

		let mut first = Ok(());
		let mut keep = |result: std::result::Result<(), kodecs_h264::Error>| {
			if first.is_ok() {
				first = result.map_err(fail);
			}
		};
		// The bytes of the open unit the packet carries, and whether the unit has any, as
		// `send` skips an empty one.
		let mut piece = Vec::new();
		'units: loop {
			let mut unit = self.decoder.unit(id);
			let mut empty = true;
			loop {
				while let Some((&byte, rest)) = packet.split_first() {
					packet = rest;
					match byte {
						0 => zeros += 1,
						// A start code ends the unit, less the zeros before it, and opens the next.
						1 if zeros >= 2 => {
							zeros = 0;
							if !(empty && piece.is_empty()) {
								keep(unit.finish_with(&piece));
							}
							piece.clear();
							continue 'units;
						}
						_ => {
							piece.resize(piece.len() + zeros, 0);
							piece.push(byte);
							zeros = 0;
						}
					}
				}
				empty &= piece.is_empty();
				keep(unit.push(&piece));
				piece.clear();
				if let Some(each) = each.as_mut() {
					while let Some(ready) = unit.next_picture() {
						each(Packet::Picture(picture(ready)));
					}
				}
				match next(&mut each) {
					Some(more) => packet = more,
					None => {
						if !empty {
							keep(unit.finish());
						}
						break 'units;
					}
				}
			}
		}
		if let Some(each) = each {
			while let Some(ready) = self.decoder.next_picture() {
				each(Packet::Picture(picture(ready)));
			}
		}
		first
	}
}

fn fail(err: kodecs_h264::Error) -> Error {
	Error::Decoder(Box::new(err))
}

/// The harness's view of a kodecs-h264 picture.
fn picture(picture: &kodecs_h264::Picture) -> Picture<'_> {
	let plane = |index: usize| {
		let plane = picture.plane(index);
		Plane {
			data: plane.data,
			stride: plane.stride,
		}
	};
	Picture {
		id: picture.tag(),
		width: picture.width(),
		height: picture.height(),
		planes: [plane(0), plane(1), plane(2)],
	}
}

/// kodecs-h264's encoder, on one thread, at a fixed QP, coding every picture intra, with its
/// reconstruction.
pub struct Encoder {
	encoder: kodecs_h264::Encoder,
	/// The access unit the last frame coded, until it is received.
	ready: Option<u64>,
	out: Vec<u8>,
}

impl Encoder {
	/// Opens an encoder for `settings`, which must ask for intra pictures at a fixed QP on one
	/// thread: kodecs-h264 has no P pictures, rate control, or threads yet.
	pub fn new(settings: &Settings) -> Result<Self> {
		let Rate::Qp(qp) = settings.rate else {
			return Err(Error::Unsupported(
				"a bitrate for kodecs-h264, which has no rate control".into(),
			));
		};
		if !settings.intra || settings.threads != 1 {
			return Err(Error::Unsupported(
				"kodecs-h264 codes intra pictures only, on one thread".into(),
			));
		}
		let size = |value: usize| u32::try_from(value).map_err(|_| Error::Unsupported(format!("{value} pixels")));
		let mut config = kodecs_h264::encode::Config::new(size(settings.width)?, size(settings.height)?, settings.fps);
		config.qp = qp;
		Ok(Self {
			encoder: kodecs_h264::Encoder::new(config).map_err(|err| Error::Encoder(Box::new(err)))?,
			ready: None,
			out: Vec::new(),
		})
	}
}

impl crate::Encoder for Encoder {
	fn send(&mut self, frame: &Picture<'_>) -> Result<()> {
		let planes = std::array::from_fn(|index| {
			let (width, height) = frame.size(index);
			PlaneRef {
				data: frame.planes[index].data,
				stride: frame.planes[index].stride,
				width,
				height,
			}
		});
		self.out.clear();
		self.encoder
			.encode(planes, &mut self.out)
			.map_err(|err| Error::Encoder(Box::new(err)))?;
		self.ready = Some(frame.id);
		Ok(())
	}

	fn flush(&mut self) -> Result<()> {
		Ok(())
	}

	fn receive(&mut self) -> Result<Option<Chunk<'_>>> {
		let Some(id) = self.ready.take() else {
			return Ok(None);
		};
		let mut reconstruction = picture(self.encoder.reconstruction());
		reconstruction.id = id;
		Ok(Some(Chunk {
			id,
			data: &self.out,
			last: true,
			reconstruction: Some(reconstruction),
		}))
	}
}

impl Decoder for Kodecs {
	fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
		if let Some(size) = self.packet {
			return self.feed(au, id, size, None);
		}
		let mut rest = au;
		// The first error, after the rest of the access unit decodes: a slice that reports the
		// picture before it lost still starts its own.
		let mut first = Ok(());
		// No unit outgrows its access unit, so this budget refuses none.
		while let Some(nal) = split_annex_b(&mut rest, au.len()).map_err(fail)? {
			if !nal.is_empty() {
				let result = self.decoder.unit(id).finish_with(nal).map_err(fail);
				if first.is_ok() {
					first = result;
				}
			}
		}
		first
	}

	fn flush(&mut self) -> Result<()> {
		self.decoder.flush().map_err(fail)
	}

	fn receive(&mut self) -> Result<Option<Picture<'_>>> {
		Ok(self.decoder.next_picture().map(picture))
	}
}

#[cfg(test)]
mod tests {
	use kodecs_h264::NaluType;

	use super::*;
	use crate::source::Frame;
	use crate::split::{MAX_EXTENSION_BYTES, nal_units};
	use crate::{access_units, encode, fixture};

	/// Every picture's I420 samples, in output order.
	fn decode(stream: &[u8]) -> Result<Vec<Vec<u8>>> {
		let mut decoder = Kodecs::new();
		let mut pictures = Vec::new();
		let mut drain = |decoder: &mut Kodecs| -> Result<()> {
			while let Some(picture) = decoder.receive()? {
				let mut i420 = Vec::new();
				picture.write_i420(&mut i420);
				pictures.push(i420);
			}
			Ok(())
		};
		let units = access_units(stream, true)?;
		for (id, au) in units.iter(stream).enumerate() {
			decoder.send(au, id as u64)?;
			drain(&mut decoder)?;
		}
		decoder.flush()?;
		drain(&mut decoder)?;
		Ok(pictures)
	}

	/// The extension units the decoder skips still pass the checks every unit does: a set
	/// `forbidden_zero_bit` is a range error, and a unit over the decoder's own bound a budget
	/// error. The base layer's level doesn't bound them, as an enhancement layer may have a higher
	/// one.
	#[test]
	fn checks_extension_units() {
		let stream = fixture("seq_64x64_pattern_5f.h264");
		let mut decoder = kodecs_h264::Decoder::new();
		let mut parser = kodecs_h264::Parser::new(stream.len());
		for (_, nal) in nal_units(&stream).take(2) {
			if let kodecs_h264::Unit::Sps(sps) = parser.parse(nal).unwrap() {
				assert!(sps.limits.max_nal_bytes < 1 << 20, "{:?}", sps.level);
			}
			decoder.unit(0).finish_with(nal).unwrap();
		}
		// Above the base layer's level, and above MAX_NAL_BYTES.
		let mut large = vec![0x55; 1 << 20];
		let mut oversized = vec![0x55; MAX_EXTENSION_BYTES + 1];
		// Types 14, 15, 16, 20, and 21.
		for header in [0x6e, 0x6f, 0x70, 0x74, 0x75] {
			assert_eq!(
				decoder.unit(0).finish_with(&[header, 0xc0, 0x80, 0x07, 0x80]),
				Ok(()),
				"{header:#x}"
			);
			assert_eq!(
				decoder.unit(0).finish_with(&[header | 0x80, 0xc0, 0x80, 0x07, 0x80]),
				Err(kodecs_h264::Error::Range),
				"{header:#x}"
			);
			large[0] = header;
			assert_eq!(decoder.unit(0).finish_with(&large), Ok(()), "{header:#x}");
			oversized[0] = header;
			assert_eq!(
				decoder.unit(0).finish_with(&oversized),
				Err(kodecs_h264::Error::Budget),
				"{header:#x}"
			);
		}
		// The base layer still decodes after them.
		for (_, nal) in nal_units(&stream).skip(2) {
			decoder.unit(0).finish_with(nal).unwrap();
		}
		decoder.flush().unwrap();
		assert!(decoder.next_picture().is_some());
	}

	/// An Extended profile SPS whose constraint flags keep it to Constrained Baseline decodes,
	/// and one without them is refused.
	#[test]
	fn extended_profile() {
		let stream = fixture("seq_64x64_pattern_5f.h264");
		let want = decode(&stream).unwrap();
		let extended = |flags: u8| {
			let mut out = Vec::new();
			for (_, nal) in nal_units(&stream) {
				out.extend_from_slice(&[0, 0, 0, 1]);
				out.extend_from_slice(nal);
				if NaluType::new(nal[0] & 0x1f) == NaluType::Sps {
					let at = out.len() - nal.len();
					assert_eq!(out[at + 2] & 0xc0, 0xc0, "the fixture is Constrained Baseline");
					out[at + 1] = 88;
					out[at + 2] = out[at + 2] & !0xc0 | flags;
				}
			}
			out
		};
		assert_eq!(decode(&extended(0xc0)).unwrap(), want);
		for flags in [0x00, 0x80, 0x40] {
			match decode(&extended(flags)) {
				Err(Error::Decoder(err)) => {
					assert_eq!(
						err.downcast_ref::<kodecs_h264::Error>(),
						Some(&kodecs_h264::Error::Unsupported),
						"{flags:#x}"
					);
				}
				other => panic!("{flags:#x}: {other:?}"),
			}
		}
	}

	/// The encoder's streams go through `encode::encode` in order, each picture decoding to its
	/// reconstruction, at a size that crops.
	#[test]
	fn encodes_what_decodes() {
		let (width, height) = (50, 34);
		let frames: Vec<Frame> = (0..4u32)
			.map(|n| Frame {
				width,
				height,
				data: (0..width * height + 2 * 25 * 17)
					.map(|i| (i as u32 * 7 + n * 13 + (i as u32 / 50) * 3) as u8)
					.collect(),
			})
			.collect();
		let settings = Settings {
			width,
			height,
			fps: (30, 1),
			rate: Rate::Qp(30),
			intra: true,
			threads: 1,
		};
		let mut encoder = Encoder::new(&settings).unwrap();
		let encoded = encode::encode(&mut encoder, &frames).unwrap();
		let want = encoded
			.reconstruction
			.clone()
			.expect("kodecs-h264 exposes its reconstruction");
		encode::compare(&want, &encode::decode(&encoded, &mut Kodecs::new()).unwrap()).unwrap();
		assert!(crate::in_scope(&encoded.stream));

		for settings in [
			Settings {
				rate: Rate::Bitrate(1_000_000),
				..settings
			},
			Settings {
				intra: false,
				..settings
			},
			Settings { threads: 2, ..settings },
		] {
			assert!(
				matches!(Encoder::new(&settings), Err(Error::Unsupported(_))),
				"{settings:?}"
			);
		}
	}
}
