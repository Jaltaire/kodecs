use std::num::NonZeroU32;

use super::*;
use crate::Decoder;

/// A small deterministic generator, so the tests need no dependency.
pub struct Rng(u64);

impl Rng {
	pub fn new(seed: u64) -> Self {
		Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
	}

	pub fn next(&mut self) -> u64 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 7;
		self.0 ^= self.0 << 17;
		self.0
	}

	pub fn below(&mut self, n: u64) -> u64 {
		self.next() % n
	}
}

/// An I420 frame of `width` by `height`.
struct Frame {
	width: usize,
	height: usize,
	planes: [Vec<u8>; 3],
}

impl Frame {
	/// A frame mixing what intra coding meets: gradients, flat areas, edges, and noise, with
	/// `n` moving it.
	fn new(width: usize, height: usize, n: usize, rng: &mut Rng) -> Self {
		let planes = std::array::from_fn(|index| {
			let shift = usize::from(index > 0);
			let (w, h) = (width >> shift, height >> shift);
			let mut plane = vec![0u8; w * h];
			for y in 0..h {
				for x in 0..w {
					let (gx, gy) = (x << shift, y << shift);
					plane[y * w + x] = match ((gx + 3 * n) / 24 + gy / 20) % 4 {
						0 => (gx * 255 / width.max(1)) as u8,
						1 => 40 + 50 * index as u8,
						2 => {
							if (gx / 3 + gy / 5) % 2 == 0 {
								16
							} else {
								235
							}
						}
						_ => rng.below(256) as u8,
					};
				}
			}
			plane
		});
		Self { width, height, planes }
	}

	fn planes(&self) -> [PlaneRef<'_>; 3] {
		std::array::from_fn(|index| {
			let shift = usize::from(index > 0);
			PlaneRef {
				data: &self.planes[index],
				stride: self.width >> shift,
				width: self.width >> shift,
				height: self.height >> shift,
			}
		})
	}
}

/// Each plane's cropped samples, row by row.
fn samples(planes: [PlaneRef<'_>; 3]) -> Vec<u8> {
	let mut out = Vec::new();
	for plane in planes {
		for row in 0..plane.height {
			out.extend_from_slice(&plane.data[row * plane.stride..][..plane.width]);
		}
	}
	out
}

/// PSNR of `got` against `want`, in dB.
fn psnr(want: &[u8], got: &[u8]) -> f64 {
	let sse: f64 = want
		.iter()
		.zip(got)
		.map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
		.sum();
	10.0 * (255.0f64.powi(2) * want.len() as f64 / sse.max(1e-9)).log10()
}

/// Encodes `frames` frames of `width` by `height` at `qp`, decodes them with the crate's own
/// decoder, and checks every picture against the encoder's reconstruction, bit for bit,
/// returning the stream and the least PSNR against the source.
fn round_trip(width: usize, height: usize, qp: u8, frames: usize) -> (Vec<u8>, f64) {
	let mut config = Config::new(width as u32, height as u32, (30, 1));
	config.rate = Rate::Quantizer(qp);
	let mut encoder = Encoder::new(config).unwrap();
	let mut rng = Rng::new(width as u64 * 1000 + height as u64 + u64::from(qp));
	let mut stream = Vec::new();
	let mut want = Vec::new();
	let mut worst = f64::INFINITY;
	for n in 0..frames {
		let frame = Frame::new(width, height, n, &mut rng);
		encoder.encode(frame.planes(), true, &mut stream).unwrap();
		let recon = encoder.reconstruction();
		assert_eq!((recon.width(), recon.height(), recon.tag()), (width, height, n as u64));
		want.push(samples(std::array::from_fn(|i| recon.plane(i))));
		worst = worst.min(psnr(&samples(frame.planes()), want.last().unwrap()));
	}
	let mut decoder = Decoder::new();
	let mut got = Vec::new();
	let mut rest = &stream[..];
	while let Some(nal) = crate::split_annex_b(&mut rest, stream.len()).unwrap() {
		decoder
			.unit(0)
			.finish_with(nal)
			.unwrap_or_else(|err| panic!("{width}x{height} at QP {qp}: {err}"));
		while let Some(picture) = decoder.next_picture() {
			got.push(samples(std::array::from_fn(|i| picture.plane(i))));
		}
	}
	// Picture order count type 2 lets the decoder output each picture at its last macroblock,
	// so none waits for the flush.
	assert_eq!(got.len(), frames, "{width}x{height} at QP {qp}: pictures held back");
	decoder.flush().unwrap();
	assert!(decoder.next_picture().is_none());
	for (n, (want, got)) in want.iter().zip(&got).enumerate() {
		assert!(
			want == got,
			"{width}x{height} at QP {qp}: frame {n} differs from the reconstruction"
		);
	}
	(stream, worst)
}

/// Every QP and a range of sizes, cropped ones included, decode to the reconstruction, and
/// quality falls as QP rises.
#[test]
fn decodes_to_the_reconstruction() {
	let mut last = f64::INFINITY;
	let mut last_len = usize::MAX;
	for qp in [0, 8, 16, 24, 32, 40, 51] {
		let (stream, quality) = round_trip(64, 48, qp, 3);
		assert!(quality <= last + 0.01, "QP {qp}: {quality:.2} dB after {last:.2}");
		assert!(
			stream.len() <= last_len,
			"QP {qp}: {} bytes after {last_len}",
			stream.len()
		);
		last = quality;
		last_len = stream.len();
		if qp <= 24 {
			assert!(quality > 35.0, "QP {qp}: {quality:.2} dB");
		}
	}
	for (width, height) in [(16, 16), (2, 2), (18, 34), (100, 66), (176, 144)] {
		round_trip(width, height, 28, 2);
	}
}

/// At QP 0, noise needs more bits than a macroblock may take, so `I_PCM` codes it, losslessly.
#[test]
fn pcm_codes_what_overflows() {
	let mut config = Config::new(32, 32, (30, 1));
	config.rate = Rate::Quantizer(0);
	let mut encoder = Encoder::new(config).unwrap();
	let mut rng = Rng::new(9);
	let planes: [Vec<u8>; 3] = std::array::from_fn(|i| {
		(0..if i == 0 { 1024 } else { 256 })
			.map(|_| rng.below(256) as u8)
			.collect()
	});
	let frame: [PlaneRef<'_>; 3] = std::array::from_fn(|i| PlaneRef {
		data: &planes[i],
		stride: if i == 0 { 32 } else { 16 },
		width: if i == 0 { 32 } else { 16 },
		height: if i == 0 { 32 } else { 16 },
	});
	let mut out = Vec::new();
	encoder.encode(frame, false, &mut out).unwrap();
	let recon = encoder.reconstruction();
	assert_eq!(samples(std::array::from_fn(|i| recon.plane(i))), samples(frame));
}

#[test]
fn refuses_bad_configs() {
	let config = |width, height, fps, qp| {
		let mut config = Config::new(width, height, fps);
		config.rate = Rate::Quantizer(qp);
		Encoder::new(config).err()
	};
	assert_eq!(config(64, 64, (30, 1), 52), Some(Error::Range));
	assert_eq!(config(64, 64, (0, 1), 26), Some(Error::Range));
	assert_eq!(config(0, 64, (30, 1), 26), Some(Error::Range));
	assert!(config(63, 64, (30, 1), 26).is_some());
	assert_eq!(config(1 << 16, 16, (30, 1), 26), Some(Error::Level));
	assert_eq!(config(u32::MAX - 1, u32::MAX - 1, (30, 1), 26), Some(Error::Level));
	let mut encoder = Encoder::new(Config::new(32, 32, (30, 1))).unwrap();
	let small = Frame::new(16, 16, 0, &mut Rng::new(1));
	assert_eq!(
		encoder.encode(small.planes(), false, &mut Vec::new()),
		Err(Error::Range)
	);
	let frame = Frame::new(32, 32, 0, &mut Rng::new(1));
	let mut wide = frame.planes();
	wide[0].stride = usize::MAX;
	assert_eq!(encoder.encode(wide, false, &mut Vec::new()), Err(Error::Range));
}

/// Levels follow the frame size and rate.
#[test]
fn picks_levels() {
	assert_eq!(level(4, 4, (30, 1), None), Ok(Level::L1));
	assert_eq!(level(80, 45, (30, 1), None), Ok(Level::L3_2));
	assert_eq!(level(80, 45, (60, 1), None), Ok(Level::L3_2));
	assert_eq!(level(120, 68, (30, 1), None), Ok(Level::L4_1));
	assert_eq!(level(120, 68, (60, 1), None), Ok(Level::L4_2));
	// Past 172 frames a second, A.3.1's fR allows only level 6 and up.
	assert_eq!(level(80, 45, (172, 1), None), Ok(Level::L5_1));
	assert_eq!(level(80, 45, (240, 1), None), Ok(Level::L6));
	assert_eq!(level(80, 45, (301, 1), None), Err(Error::Level));
	// A bitrate past MaxBR, and its one-second buffer past MaxCPB, raise the level.
	let bitrate = |bits| NonZeroU32::new(bits);
	assert_eq!(level(4, 4, (30, 1), bitrate(64_000)), Ok(Level::L1));
	assert_eq!(level(4, 4, (30, 1), bitrate(64_001)), Ok(Level::L1_1));
	assert_eq!(level(80, 45, (30, 1), bitrate(20_000_000)), Ok(Level::L3_2));
	assert_eq!(level(80, 45, (30, 1), bitrate(20_000_001)), Ok(Level::L4_1));
	assert_eq!(level(80, 45, (30, 1), bitrate(800_000_000)), Ok(Level::L6_2));
	assert_eq!(level(80, 45, (30, 1), bitrate(800_000_001)), Err(Error::Level));
	let mut config = Config::new(1280, 720, (30, 1));
	config.rate = Rate::Constant {
		bitrate: NonZeroU32::MAX,
	};
	assert_eq!(Encoder::new(config).err(), Some(Error::Level));
}

/// A seeded sequence of holds, horizontal pans and scene changes. The long first
/// run crosses frame_num wrap before two adjacent IDRs reset it.
#[test]
fn requested_keys_and_predictions() {
	use crate::{Marking, Parser, Unit};
	for seed in 0..24 {
		let mut rng = Rng::new(seed);
		let (width, height) = (2 + 2 * rng.below(32) as usize, 2 + 2 * rng.below(24) as usize);
		let mut config = Config::new(width as u32, height as u32, (30, 1));
		config.rate = Rate::Quantizer(rng.below(52) as u8);
		let mut encoder = Encoder::new(config).unwrap();
		let mut parser = Parser::new(usize::MAX);
		let mut decoder = Decoder::new();
		let mut frame = Frame::new(width, height, 0, &mut rng);
		let mut last_key = 0;
		let mut id = 0;
		for n in 0..32 {
			let key = match n {
				1..=17 => false,
				18 | 19 => true,
				_ => rng.below(4) == 0,
			};
			match rng.below(3) {
				0 => {}
				1 => {
					for (i, plane) in frame.planes.iter_mut().enumerate() {
						let shift = usize::from(i > 0);
						for row in plane.chunks_exact_mut(width >> shift) {
							row.rotate_left(2 >> shift);
						}
					}
				}
				_ => {
					for plane in &mut frame.planes {
						for pixel in plane {
							*pixel = rng.next() as u8;
						}
					}
				}
			}
			let mut au = Vec::new();
			encoder.encode(frame.planes(), key, &mut au).unwrap();
			let idr = n == 0 || key;
			let mut rest = au.as_slice();
			if idr {
				last_key = n;
				assert!(matches!(parser.next(&mut rest).unwrap(), Some(Unit::Sps(_))));
				assert!(matches!(parser.next(&mut rest).unwrap(), Some(Unit::Pps(_))));
			}
			let Some(Unit::Slice { nal, header, sps, .. }) = parser.next(&mut rest).unwrap() else {
				panic!("missing slice");
			};
			assert!(rest.is_empty());
			assert_eq!(sps.max_num_ref_frames, 1);
			let restriction = sps.vui.as_ref().unwrap().restriction.unwrap();
			assert_eq!(restriction.max_dec_frame_buffering, 1);
			assert_ne!(nal.ref_idc, 0);
			assert_eq!(header.frame_num, (n - last_key) % 16);
			if idr {
				assert_eq!(nal.type_, NaluType::SliceIdr);
				assert_eq!(header.slice_type, SliceType::I);
				assert_eq!(header.idr_pic_id, Some(id));
				id ^= 1;
			} else {
				assert_eq!(nal.type_, NaluType::Slice);
				assert_eq!(header.slice_type, SliceType::P);
				assert_eq!(header.marking, Some(Marking::Sliding));
				assert_eq!(header.num_ref_idx_l0_active, 1);
			}
			let mut rest = au.as_slice();
			while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
				decoder.unit(n.into()).finish_with(nal).unwrap();
			}
			let got = decoder.next_picture().unwrap();
			let want = encoder.reconstruction();
			assert_eq!(want.tag(), u64::from(n));
			assert_eq!(
				samples(std::array::from_fn(|i| got.plane(i))),
				samples(std::array::from_fn(|i| want.plane(i))),
				"seed {seed}, frame {n}"
			);
			assert!(decoder.next_picture().is_none());
		}
	}
}

/// Read the actual skip run and first motion difference. Reconstruction alone
/// would also pass for a P slice filled with intra macroblocks.
#[test]
fn skip_and_pan() {
	use crate::{BitReader, Parser, Unit, split_annex_b, unescape};
	let mut encoder = Encoder::new(Config::new(32, 16, (30, 1))).unwrap();
	let mut frame = Frame::new(32, 16, 0, &mut Rng::new(0));
	for plane in &mut frame.planes {
		plane.fill(128);
	}
	let mut parser = Parser::new(usize::MAX);
	let mut send = |frame: &Frame, key| {
		let mut au = Vec::new();
		encoder.encode(frame.planes(), key, &mut au).unwrap();
		let mut rest = au.as_slice();
		while let Some(nal) = split_annex_b(&mut rest, au.len()).unwrap() {
			if let Unit::Slice { header, .. } = parser.parse(nal).unwrap() {
				return (unescape(&nal[1..], au.len()).unwrap(), header.header_bit_size - 8);
			}
		}
		panic!("missing slice");
	};
	fn data((rbsp, offset): &(Vec<u8>, usize)) -> BitReader<'_> {
		let mut bits = BitReader::rbsp(rbsp, true).unwrap();
		bits.skip_bits(*offset).unwrap();
		bits
	}
	send(&frame, false);
	let still = send(&frame, false);
	let mut bits = data(&still);
	assert_eq!(bits.read_ue().unwrap(), 2);
	assert!(!bits.more_data());
	for c in [1, 2] {
		frame.planes[c].fill(200);
		assert_eq!(data(&send(&frame, false)).read_ue().unwrap(), 0, "plane {c} changed");
	}
	for (i, pixel) in frame.planes[0].iter_mut().enumerate() {
		*pixel = ((i % 32) * 7 + (i / 32) * 13) as u8;
	}
	send(&frame, true);
	for row in frame.planes[0].as_chunks_mut::<32>().0 {
		row.rotate_left(1);
	}
	let pan = send(&frame, false);
	let mut bits = data(&pan);
	assert_eq!(bits.read_ue().unwrap(), 0);
	assert_eq!(bits.read_ue().unwrap(), 0, "P_L0_16x16");
	assert_eq!([bits.read_se().unwrap(), bits.read_se().unwrap()], [4, 0]);
}

/// A clip the rate tests code: `frames` frames of `width` by `height`, still, panning, noise, or
/// cutting from still to noise a third of the way in, past what the rate's model has seen.
fn clip(kind: &str, width: usize, height: usize, frames: usize) -> Vec<Frame> {
	let mut rng = Rng::new(7);
	let mut frame = Frame::new(width, height, 0, &mut rng);
	(0..frames)
		.map(|n| {
			match kind {
				"still" => {}
				"cut" if n < frames / 3 => {}
				"pan" => {
					for (i, plane) in frame.planes.iter_mut().enumerate() {
						let shift = usize::from(i > 0);
						for row in plane.chunks_exact_mut(width >> shift) {
							row.rotate_left(2 >> shift);
						}
					}
				}
				_ => {
					for plane in &mut frame.planes {
						plane.fill_with(|| rng.next() as u8);
					}
				}
			}
			Frame {
				width,
				height,
				planes: frame.planes.clone(),
			}
		})
		.collect()
}

/// Both bitrate modes over still, panning, noise, and cut clips, with a key frame requested midway:
/// every picture decodes to the reconstruction, a higher bitrate codes at lower QPs, and the
/// constant mode's one-second buffer, replayed here from the stream alone, overflows only at
/// QP 51.
#[test]
fn rate_control() {
	use crate::{Parser, Unit};
	let (width, height, frames) = (160, 96, 60);
	for kind in ["still", "pan", "noise", "cut"] {
		let clip = clip(kind, width, height, frames);
		// At one frame a second, each frame's budget is all the room the buffer has left, so a
		// frame the model underestimates overflows unless it is coded again.
		for (constant, fps) in [(false, 30), (true, 30), (true, 1)] {
			let (mut first, mut last) = (None, i32::MAX);
			for bitrate in [100_000, 400_000, 1_600_000] {
				let bitrate = NonZeroU32::new(bitrate).unwrap();
				let mut config = Config::new(width as u32, height as u32, (fps, 1));
				config.rate = if constant {
					Rate::Constant { bitrate }
				} else {
					Rate::Variable { bitrate }
				};
				let mut encoder = Encoder::new(config).unwrap();
				let mut parser = Parser::new(usize::MAX);
				let mut decoder = Decoder::new();
				let (buffer, drain) = (f64::from(bitrate.get()), f64::from(bitrate.get()) / f64::from(fps));
				let mut fill = 0.0;
				let mut qps = 0;
				for (n, frame) in clip.iter().enumerate() {
					let mut au = Vec::new();
					encoder.encode(frame.planes(), n == frames / 2, &mut au).unwrap();
					let bits = 8 * au.len();
					let mut rest = au.as_slice();
					let mut qp = None;
					while let Some(unit) = parser.next(&mut rest).unwrap() {
						if let Unit::Slice { header, .. } = unit {
							qp = Some(header.slice_qp);
						}
					}
					let qp = qp.unwrap();
					if constant {
						assert!(
							fill + bits as f64 <= buffer || qp == 51,
							"{kind} at {bitrate}: frame {n} overflows the buffer at QP {qp}"
						);
					}
					// The encoder forgives what a picture at QP 51 adds past the buffer.
					let next = (fill + bits as f64 - drain).max(0.0);
					fill = if qp == 51 { next.min(fill.max(buffer)) } else { next };
					qps += qp;

					let mut rest = au.as_slice();
					while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
						decoder.unit(n as u64).finish_with(nal).unwrap();
					}
					let got = decoder.next_picture().unwrap();
					let want = encoder.reconstruction();
					assert!(
						samples(std::array::from_fn(|i| got.plane(i)))
							== samples(std::array::from_fn(|i| want.plane(i))),
						"{kind} at {bitrate}: frame {n} differs from the reconstruction"
					);
				}
				// A higher rate never raises the QPs, and every clip needs more bits than the lowest
				// rate gives at QP 0, so the highest lowers them.
				assert!(
					qps <= last,
					"{kind} at {bitrate}: QPs summing {qps} where a lower rate's summed {last}"
				);
				first.get_or_insert(qps);
				last = qps;
			}
			assert!(
				Some(last) < first,
				"{kind}: the highest rate's QPs are no lower than the lowest's"
			);
		}
	}
}
