//! The encoder: Constrained Baseline I frames at a fixed QP, CAVLC, with each macroblock's 16x16
//! or 4x4 intra prediction chosen by SATD.

pub(crate) mod cavlc;
mod macroblock;
mod transform;

use crate::PlaneRef;
use crate::decode::deblock;
use crate::decode::macroblock::Context;
use crate::decode::picture::{Format, Picture};
use crate::decode::state::{Mbs, SliceParams};
use crate::syntax::write::{BitWriter, nal, slice_bits};
use crate::syntax::{
	Error, Level, Limits, NaluHeader, NaluType, PicOrderCnt, Pps, PpsBuilder, Profile, Restriction, SliceHeaderBuilder,
	SliceType, Sps, SpsBuilder, Timing, Vui,
};

use macroblock::{Coder, Source};

/// The most bits a macroblock's `macroblock_layer()` may take in 8-bit 4:2:0, `128 + RawMbBits`
/// (A.3.1); one that would take more is coded as `I_PCM`, which takes fewer.
const MAX_MB_BITS: usize = 128 + 3072;

/// `frame_num`'s bits, `log2_max_frame_num_minus4 + 4`.
const LOG2_MAX_FRAME_NUM: u8 = 4;

/// How an [`Encoder`] codes its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
	/// Luma width in pixels, even.
	pub width: u32,
	/// Luma height in pixels, even.
	pub height: u32,
	/// Frames per second, as a numerator and denominator, which the stream's timing and level
	/// carry.
	pub fps: (u32, u32),
	/// The QP of every macroblock, up to 51: lower is better quality and more bits. A fixed QP
	/// bounds no bitrate or picture size, so the stream's level holds its frame size and rate
	/// but not `MaxBR` or `MinCR`.
	pub qp: u8,
}

impl Config {
	/// Frames of `width` by `height` at `fps`, at QP 26.
	pub fn new(width: u32, height: u32, fps: (u32, u32)) -> Self {
		Self {
			width,
			height,
			fps,
			qp: 26,
		}
	}
}

/// An H.264 encoder writing Constrained Baseline streams of I frames at a fixed QP: CAVLC, with
/// each macroblock's 16x16 or 4x4 intra prediction chosen by SATD, and the deblocking filter on.
///
/// Feed it 8-bit 4:2:0 frames with [`encode`](Self::encode), which appends each frame's access
/// unit: the first an IDR picture after the SPS and PPS, the rest non-IDR I pictures, each
/// output as soon as it is decoded. [`reconstruction`](Self::reconstruction) is the picture a
/// decoder outputs for the last.
pub struct Encoder {
	config: Config,
	sps: Sps,
	pps: Pps,
	lambda: u32,
	src: Source,
	pic: Picture,
	mbs: Mbs,
	frames: u64,
	/// The macroblock being written, until it is known to fit.
	mb: BitWriter,
}

impl Encoder {
	/// An encoder for `config`, failing with `Range` on a QP over 51, an odd or zero size, or a
	/// zero frame rate, and with `Level` on a size or rate past every level.
	pub fn new(config: Config) -> Result<Self, Error> {
		let (num, den) = config.fps;
		if config.qp > 51 || num == 0 || den == 0 || config.width == 0 || config.height == 0 {
			return Err(Error::Range);
		}
		let level = level(config.width.div_ceil(16), config.height.div_ceil(16), config.fps)?;
		let sps = SpsBuilder::new(Profile::Baseline, level)
			// constraint_set0_flag and constraint_set1_flag: Constrained Baseline.
			.constraint_flags(0xc0)
			.resolution(config.width, config.height)
			.log2_max_frame_num(LOG2_MAX_FRAME_NUM)
			.pic_order_cnt(PicOrderCnt::Decode)
			.vui(Vui {
				aspect_ratio: None,
				overscan_appropriate: None,
				video_signal: None,
				chroma_loc: None,
				timing: Some(Timing {
					num_units_in_tick: den,
					time_scale: num.checked_mul(2).ok_or(Error::Range)?,
					fixed_frame_rate: true,
				}),
				nal_hrd: None,
				vcl_hrd: None,
				low_delay_hrd: false,
				pic_struct_present: false,
				// Nothing reordered or held: a decoder outputs each picture as it decodes it.
				restriction: Some(Restriction {
					motion_vectors_over_pic_boundaries: true,
					max_bytes_per_pic_denom: 0,
					max_bits_per_mb_denom: 0,
					log2_max_mv_length_horizontal: 16,
					log2_max_mv_length_vertical: 16,
					max_num_reorder_frames: 0,
					max_dec_frame_buffering: 1,
				}),
			})
			.build()?;
		let pps = PpsBuilder::new(&sps).pic_init_qp(config.qp.into()).build()?;
		let format = Format::new(&sps)?;
		let qp = f64::from(config.qp);
		Ok(Self {
			config,
			lambda: ((qp - 12.0) / 6.0).exp2().round().max(1.0) as u32,
			pic: Picture::new(&format, 0),
			sps,
			pps,
			src: Source::default(),
			mbs: Mbs::default(),
			frames: 0,
			mb: BitWriter::default(),
		})
	}

	/// The configuration the encoder was made with.
	pub fn config(&self) -> &Config {
		&self.config
	}

	/// Encodes `frame`'s Y, Cb, and Cr planes, appending its access unit, as Annex B NAL units,
	/// to `out`. Fails with `Range` when the planes are not the configured size.
	pub fn encode(&mut self, frame: [PlaneRef<'_>; 3], out: &mut Vec<u8>) -> Result<(), Error> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		self.load(&frame, width_mbs, height_mbs)?;
		let idr = self.frames == 0;
		let header = NaluHeader {
			ref_idc: 3,
			type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
		};
		let mut slice = SliceHeaderBuilder::new(&self.sps, &self.pps, SliceType::I)
			.frame_num((self.frames % (1 << LOG2_MAX_FRAME_NUM)) as u32);
		if idr {
			slice = slice.idr_pic_id(0);
		}
		let slice = slice.build(header)?;
		let mut w = slice_bits(&slice, header, &self.sps, &self.pps)?;

		let total = width_mbs * height_mbs;
		self.mbs.reset(width_mbs, height_mbs);
		self.pic.tag = self.frames;
		self.pic.motion.reset(total);
		self.pic.motion.intra.fill(true);
		let params = [SliceParams {
			disable: 0,
			alpha_offset: 0,
			beta_offset: 0,
			chroma_qp_offset: [self.pps.chroma_qp_index_offset, self.pps.second_chroma_qp_index_offset],
		}];
		let mut coder = Coder {
			src: &self.src,
			pic: &mut self.pic,
			mbs: &mut self.mbs,
			qp: self.config.qp.into(),
			lambda: self.lambda,
		};
		for addr in 0..total {
			let (x, y) = (addr % width_mbs, addr / width_mbs);
			let (left, top) = coder
				.mbs
				.neighbour_totals((x > 0).then(|| addr - 1), (y > 0).then(|| addr - width_mbs));
			let ctx = Context {
				p: false,
				b: false,
				transform_8x8: self.pps.transform_8x8_mode,
				direct_8x8: self.sps.direct_8x8_inference,
				extended_levels: false,
				refs: [0, 0],
				left,
				top,
			};
			self.mb.clear();
			let coded = match coder.code(addr) {
				Ok(mb) => match cavlc::write(&mut self.mb, &ctx, &mb) {
					Ok(()) if self.mb.len() <= MAX_MB_BITS => Some(mb),
					Ok(()) | Err(Error::Range) => None,
					Err(err) => return Err(err),
				},
				Err(Error::Range) => None,
				Err(err) => return Err(err),
			};
			let mb = match coded {
				Some(mb) => {
					w.append(&self.mb);
					mb
				}
				None => {
					// Straight into the slice, as its samples align to the slice's bytes.
					let mb = coder.pcm(addr);
					cavlc::write(&mut w, &ctx, &mb)?;
					mb
				}
			};
			coder.store(addr, &mb);
			// A row is filtered once the row below, which predicts from its unfiltered samples,
			// is reconstructed.
			if x + 1 == width_mbs && y > 0 {
				deblock::row(&mut coder.pic.planes, &coder.pic.motion, coder.mbs, &params, y - 1);
			}
		}
		deblock::row(
			&mut self.pic.planes,
			&self.pic.motion,
			&self.mbs,
			&params,
			height_mbs - 1,
		);

		if idr {
			self.sps.write(3, out)?;
			self.pps.write(3, out)?;
		}
		nal(header, &w.trailing(), out)?;
		self.frames += 1;
		Ok(())
	}

	/// Copies `frame` into the source, padded to whole macroblocks.
	fn load(&mut self, frame: &[PlaneRef<'_>; 3], width_mbs: usize, height_mbs: usize) -> Result<(), Error> {
		for (index, plane) in frame.iter().enumerate() {
			let shift = usize::from(index > 0);
			let (width, height) = (
				self.config.width as usize >> shift,
				self.config.height as usize >> shift,
			);
			let span = (height - 1)
				.checked_mul(plane.stride)
				.and_then(|rows| rows.checked_add(width));
			if (plane.width, plane.height) != (width, height)
				|| plane.stride < width
				|| span.is_none_or(|span| plane.data.len() < span)
			{
				return Err(Error::Range);
			}
			let (stride, rows) = ((16 * width_mbs) >> shift, (16 * height_mbs) >> shift);
			let out = &mut self.src.planes[index];
			out.clear();
			for row in 0..rows {
				let src = &plane.data[row.min(height - 1) * plane.stride..][..width];
				out.extend_from_slice(src);
				out.resize(out.len() + stride - width, src[width - 1]);
			}
			self.src.strides[index] = stride;
		}
		Ok(())
	}

	/// The picture a decoder outputs for the last frame [`encode`](Self::encode) coded, deblocked
	/// and cropped, tagged with that frame's index from 0.
	pub fn reconstruction(&self) -> &Picture {
		&self.pic
	}
}

/// The lowest level whose frame size, macroblock rate, and NAL unit size (Table A-1), and frame
/// interval (A.3.1's `fR`), hold frames of `width_mbs` by `height_mbs` macroblocks at `fps`,
/// every macroblock at its most bits.
///
/// A fixed QP bounds no bitrate or picture size, so `MaxBR` and each access unit's `MinCR`
/// bound are left to rate control, as x264 leaves them in CQP without a VBV.
fn level(width_mbs: u32, height_mbs: u32, fps: (u32, u32)) -> Result<Level, Error> {
	// Each level with its MaxMBPS and its most frames a second, `1 / fR`.
	const LEVELS: [(Level, u64, u64); 19] = [
		(Level::L1, 1485, 172),
		(Level::L1_1, 3000, 172),
		(Level::L1_2, 6000, 172),
		(Level::L1_3, 11880, 172),
		(Level::L2, 11880, 172),
		(Level::L2_1, 19800, 172),
		(Level::L2_2, 20250, 172),
		(Level::L3, 40500, 172),
		(Level::L3_1, 108000, 172),
		(Level::L3_2, 216000, 172),
		(Level::L4, 245760, 172),
		(Level::L4_1, 245760, 172),
		(Level::L4_2, 522240, 172),
		(Level::L5, 589824, 172),
		(Level::L5_1, 983040, 172),
		(Level::L5_2, 2073600, 172),
		(Level::L6, 4177920, 300),
		(Level::L6_1, 8355840, 300),
		(Level::L6_2, 16711680, 300),
	];
	let (w, h) = (u64::from(width_mbs), u64::from(height_mbs));
	let frame = w * h;
	// Past every level, and bounding the products below.
	if frame > u64::from(crate::syntax::MAX_FS) {
		return Err(Error::Level);
	}
	// The macroblocks a second, rounded up.
	let rate = (frame * u64::from(fps.0)).div_ceil(u64::from(fps.1));
	// Every macroblock at its most, plus emulation prevention's worst case, a byte in three.
	let bytes = frame as usize * MAX_MB_BITS / 8 * 3 / 2 + 1024;
	for (level, max_mbps, max_fps) in LEVELS {
		let limits = Limits::new(Profile::Baseline, false, level)?;
		let max_fs = u64::from(limits.max_fs);
		if frame <= max_fs
			&& w * w <= 8 * max_fs
			&& h * h <= 8 * max_fs
			&& rate <= max_mbps
			&& u64::from(fps.0) <= max_fps * u64::from(fps.1)
			&& bytes <= limits.max_nal_bytes
		{
			return Ok(level);
		}
	}
	Err(Error::Level)
}

#[cfg(test)]
pub(crate) mod tests {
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
		config.qp = qp;
		let mut encoder = Encoder::new(config).unwrap();
		let mut rng = Rng::new(width as u64 * 1000 + height as u64 + u64::from(qp));
		let mut stream = Vec::new();
		let mut want = Vec::new();
		let mut worst = f64::INFINITY;
		for n in 0..frames {
			let frame = Frame::new(width, height, n, &mut rng);
			encoder.encode(frame.planes(), &mut stream).unwrap();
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
		config.qp = 0;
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
		encoder.encode(frame, &mut out).unwrap();
		let recon = encoder.reconstruction();
		assert_eq!(samples(std::array::from_fn(|i| recon.plane(i))), samples(frame));
	}

	#[test]
	fn refuses_bad_configs() {
		let config = |width, height, fps, qp| {
			let mut config = Config::new(width, height, fps);
			config.qp = qp;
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
		assert_eq!(encoder.encode(small.planes(), &mut Vec::new()), Err(Error::Range));
		let frame = Frame::new(32, 32, 0, &mut Rng::new(1));
		let mut wide = frame.planes();
		wide[0].stride = usize::MAX;
		assert_eq!(encoder.encode(wide, &mut Vec::new()), Err(Error::Range));
	}

	/// Levels follow the frame size and rate.
	#[test]
	fn picks_levels() {
		assert_eq!(level(4, 4, (30, 1)), Ok(Level::L1));
		assert_eq!(level(80, 45, (30, 1)), Ok(Level::L3_2));
		assert_eq!(level(80, 45, (60, 1)), Ok(Level::L3_2));
		assert_eq!(level(120, 68, (30, 1)), Ok(Level::L4_1));
		assert_eq!(level(120, 68, (60, 1)), Ok(Level::L4_2));
		// Past 172 frames a second, A.3.1's fR allows only level 6 and up.
		assert_eq!(level(80, 45, (172, 1)), Ok(Level::L5_1));
		assert_eq!(level(80, 45, (240, 1)), Ok(Level::L6));
		assert_eq!(level(80, 45, (301, 1)), Err(Error::Level));
	}
}
