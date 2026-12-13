//! Constrained Baseline at a fixed QP or a target bitrate, with one reference picture and CAVLC.

pub(crate) mod cavlc;
mod macroblock;
mod rate;
mod transform;

pub use rate::Rate;

use std::num::NonZeroU32;

use crate::PlaneRef;
use crate::decode::deblock;
use crate::decode::macroblock::{Context, Kind};
use crate::decode::mc::Kernels;
use crate::decode::picture::{Format, Picture};
use crate::decode::state::{Mbs, SliceParams};
use crate::syntax::write::{BitWriter, nal, slice_bits};
use crate::syntax::{
	Error, Level, Limits, NaluHeader, NaluType, PicOrderCnt, Pps, PpsBuilder, Profile, Restriction, SliceHeaderBuilder,
	SliceType, Sps, SpsBuilder, Timing, Vui,
};

use macroblock::{Coder, Source};
use rate::Control;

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
	/// How the encoder spends bits.
	pub rate: Rate,
}

impl Config {
	/// Frames of `width` by `height` at `fps`, at QP 26.
	pub fn new(width: u32, height: u32, fps: (u32, u32)) -> Self {
		Self {
			width,
			height,
			fps,
			rate: Rate::default(),
		}
	}
}

/// How an [`Encoder`] picks each picture's QP.
enum Spend {
	Fixed(u8),
	Rate(Control),
}

/// An H.264 encoder writing Constrained Baseline streams at a fixed QP or a target bitrate.
///
/// Feed it 8-bit 4:2:0 frames with [`encode`](Self::encode). The first frame and each requested
/// key frame start a new sequence with the SPS, PPS and an IDR picture. Each other frame is a P
/// picture predicted from the previous [`reconstruction`](Self::reconstruction). A decoder can
/// output each picture immediately.
pub struct Encoder {
	config: Config,
	sps: Sps,
	pps: Pps,
	spend: Spend,
	src: Source,
	pic: Picture,
	/// The last successfully coded picture, deblocked and extended for motion compensation.
	reference: Picture,
	kernels: Kernels,
	max_vmv: i32,
	frame_num: u32,
	idr_pic_id: u32,
	mbs: Mbs,
	frames: u64,
	/// The macroblock being written, until it is known to fit.
	mb: BitWriter,
}

impl Encoder {
	/// An encoder for `config`, failing with `Range` on a QP over 51, an odd or zero size, or a
	/// zero frame rate, and with `Level` on a size, frame rate, or bitrate past every level.
	pub fn new(config: Config) -> Result<Self, Error> {
		let (num, den) = config.fps;
		if num == 0 || den == 0 || config.width == 0 || config.height == 0 {
			return Err(Error::Range);
		}
		let (width_mbs, height_mbs) = (config.width.div_ceil(16), config.height.div_ceil(16));
		let bitrate = match config.rate {
			Rate::Variable { bitrate } | Rate::Constant { bitrate } => Some(bitrate),
			Rate::Quantizer(_) => None,
		};
		let level = level(width_mbs, height_mbs, config.fps, bitrate)?;
		// The level bounds the macroblocks.
		let macroblocks = width_mbs * height_mbs;
		let control = |bitrate, constant| {
			let caps = au_bits(level, config.fps, macroblocks);
			Spend::Rate(Control::new(bitrate, constant, config.fps, macroblocks, caps))
		};
		let spend = match config.rate {
			Rate::Quantizer(qp) if qp <= 51 => Spend::Fixed(qp),
			Rate::Quantizer(_) => return Err(Error::Range),
			Rate::Variable { bitrate } => control(bitrate, false),
			Rate::Constant { bitrate } => control(bitrate, true),
		};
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
		// A fixed QP codes no slice_qp_delta; a varying one is coded from the middle.
		let init_qp = match spend {
			Spend::Fixed(qp) => qp,
			Spend::Rate(_) => 26,
		};
		let pps = PpsBuilder::new(&sps).pic_init_qp(init_qp.into()).build()?;
		let format = Format::new(&sps)?;
		Ok(Self {
			config,
			spend,
			pic: Picture::new(&format, 0),
			reference: Picture::new(&format, 0),
			kernels: Kernels::detect(),
			// MaxVmvR in quarter samples (Table A-1).
			max_vmv: 4 * match level {
				Level::L1 | Level::L1B => 64,
				Level::L1_1 | Level::L1_2 | Level::L1_3 | Level::L2 => 128,
				Level::L2_1 | Level::L2_2 | Level::L3 => 256,
				Level::L6 | Level::L6_1 | Level::L6_2 => 8192,
				_ => 512,
			},
			frame_num: 0,
			idr_pic_id: 0,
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
	/// to `out`. The first frame is always an IDR picture. Pass `key` to request another.
	/// Fails with `Range` when the planes are not the configured size.
	pub fn encode(&mut self, frame: [PlaneRef<'_>; 3], key: bool, out: &mut Vec<u8>) -> Result<(), Error> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		self.load(&frame, width_mbs, height_mbs)?;
		let idr = self.frames == 0 || key;
		let frame_num = if idr { 0 } else { self.frame_num };
		let (mut qp, complexity) = match &self.spend {
			Spend::Fixed(qp) => (*qp, 0),
			Spend::Rate(control) => {
				let reference = (!idr).then_some(&self.reference);
				let complexity = macroblock::complexity(&self.src, reference, width_mbs, height_mbs);
				(control.qp(idr, complexity), complexity)
			}
		};
		let start = out.len();
		let mut first = true;
		loop {
			self.picture(idr, frame_num, qp, out)?;
			let Spend::Rate(control) = &mut self.spend else {
				break;
			};
			let bits = 8 * (out.len() - start);
			// QP rises on each retry, so this ends by QP 51.
			if qp == 51 || control.fits(idr, bits) {
				control.commit(idr, complexity, qp, bits);
				break;
			}
			qp = control.retry(idr, qp, bits, std::mem::take(&mut first));
			out.truncate(start);
		}
		self.pic.extend();
		std::mem::swap(&mut self.pic, &mut self.reference);
		if idr {
			self.idr_pic_id ^= 1;
		}
		self.frame_num = (frame_num + 1) % (1 << LOG2_MAX_FRAME_NUM);
		self.frames += 1;
		Ok(())
	}

	/// Codes the loaded frame at `qp` into the picture, appending its access unit to `out`.
	fn picture(&mut self, idr: bool, frame_num: u32, qp: u8, out: &mut Vec<u8>) -> Result<(), Error> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		let header = NaluHeader {
			ref_idc: 3,
			type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
		};
		let kind = if idr { SliceType::I } else { SliceType::P };
		let mut slice = SliceHeaderBuilder::new(&self.sps, &self.pps, kind)
			.frame_num(frame_num)
			.slice_qp(qp.into());
		if idr {
			slice = slice.idr_pic_id(self.idr_pic_id);
		}
		let slice = slice.build(header)?;
		let mut w = slice_bits(&slice, header, &self.sps, &self.pps)?;

		let total = width_mbs * height_mbs;
		self.mbs.reset(width_mbs, height_mbs);
		self.pic.tag = self.frames;
		self.pic.motion.reset(total);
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
			qp: qp.into(),
			lambda: ((f64::from(qp) - 12.0) / 6.0).exp2().round().max(1.0) as u32,
			kernels: &self.kernels,
			max_vmv: self.max_vmv,
		};
		let mut skipped = 0;
		for addr in 0..total {
			let (x, y) = (addr % width_mbs, addr / width_mbs);
			let (left, top) = coder
				.mbs
				.neighbour_totals((x > 0).then(|| addr - 1), (y > 0).then(|| addr - width_mbs));
			let ctx = Context {
				p: !idr,
				b: false,
				transform_8x8: self.pps.transform_8x8_mode,
				direct_8x8: self.sps.direct_8x8_inference,
				extended_levels: false,
				refs: [slice.num_ref_idx_l0_active, 0],
				left,
				top,
			};
			self.mb.clear();
			let coded = coder
				.code(addr, (!idr).then_some(&self.reference))
				.and_then(|(mb, mv)| {
					if mb.kind != Kind::Skip {
						cavlc::write(&mut self.mb, &ctx, &mb)?;
						if self.mb.len() > MAX_MB_BITS {
							return Err(Error::Range);
						}
					}
					Ok((mb, mv))
				});
			let (mb, mv) = match coded {
				Ok(coded) => coded,
				Err(Error::Range) => (coder.pcm(addr), None),
				Err(err) => return Err(err),
			};
			if mb.kind == Kind::Skip {
				skipped += 1;
			} else {
				if ctx.p {
					w.ue(std::mem::take(&mut skipped))?;
				}
				if mb.kind == Kind::Pcm {
					// PCM samples align to the slice's bytes, after mb_skip_run.
					cavlc::write(&mut w, &ctx, &mb)?;
				} else {
					w.append(&self.mb);
				}
			}
			coder.store(addr, &mb, mv);
			// A row is filtered once the row below, which predicts from its unfiltered samples,
			// is reconstructed.
			if x + 1 == width_mbs && y > 0 {
				deblock::row(&mut coder.pic.planes, &coder.pic.motion, coder.mbs, &params, y - 1);
			}
		}
		if skipped > 0 {
			w.ue(skipped)?;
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
		nal(header, &w.trailing(), out)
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
		&self.reference
	}
}

/// Each level with its MaxMBPS, its most frames a second (`1 / fR`), and its MaxBR in the 1000
/// bits (`cpbBrVclFactor`) that bound even a stream of VCL NAL units alone, and MinCR (Table A-1).
const LEVELS: [(Level, u64, u64, u64, u64); 19] = [
	(Level::L1, 1485, 172, 64, 2),
	(Level::L1_1, 3000, 172, 192, 2),
	(Level::L1_2, 6000, 172, 384, 2),
	(Level::L1_3, 11880, 172, 768, 2),
	(Level::L2, 11880, 172, 2000, 2),
	(Level::L2_1, 19800, 172, 4000, 2),
	(Level::L2_2, 20250, 172, 4000, 2),
	(Level::L3, 40500, 172, 10000, 2),
	(Level::L3_1, 108000, 172, 14000, 4),
	(Level::L3_2, 216000, 172, 20000, 4),
	(Level::L4, 245760, 172, 20000, 4),
	(Level::L4_1, 245760, 172, 50000, 2),
	(Level::L4_2, 522240, 172, 50000, 2),
	(Level::L5, 589824, 172, 135000, 2),
	(Level::L5_1, 983040, 172, 240000, 2),
	(Level::L5_2, 2073600, 172, 240000, 2),
	(Level::L6, 4177920, 300, 240000, 2),
	(Level::L6_1, 8355840, 300, 480000, 2),
	(Level::L6_2, 16711680, 300, 800000, 2),
];

/// The lowest level whose frame size, macroblock rate, and NAL unit size (Table A-1), and frame
/// interval (A.3.1's `fR`), hold frames of `width_mbs` by `height_mbs` macroblocks at `fps`,
/// every macroblock at its most bits, and whose `MaxBR` holds `bitrate`. No HRD parameters are
/// signaled, so a decoder assumes the level's; its `MaxCPB` is at least a second at `MaxBR`, so
/// it holds a bitrate's one-second buffer too.
///
/// A fixed QP bounds no bitrate or picture size, so without a `bitrate`, `MaxBR` and each access
/// unit's `MinCR` bound are left unchecked, as x264 leaves them in CQP without a VBV; with one,
/// rate control holds each access unit to [`au_bits`].
fn level(width_mbs: u32, height_mbs: u32, fps: (u32, u32), bitrate: Option<NonZeroU32>) -> Result<Level, Error> {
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
	let bits = bitrate.map_or(0, |bitrate| u64::from(bitrate.get()));
	for (level, max_mbps, max_fps, max_br, _) in LEVELS {
		let limits = Limits::new(Profile::Baseline, false, level)?;
		// MaxCPB, at cpbBrNalFactor's 1200 bits, is at least MaxBR at every level.
		debug_assert!(8 * limits.max_nal_bytes as u64 >= 1200 * max_br);
		let max_fs = u64::from(limits.max_fs);
		if frame <= max_fs
			&& w * w <= 8 * max_fs
			&& h * h <= 8 * max_fs
			&& rate <= max_mbps
			&& u64::from(fps.0) <= max_fps * u64::from(fps.1)
			&& bytes <= limits.max_nal_bytes
			&& bits <= 1000 * max_br
		{
			return Ok(level);
		}
	}
	Err(Error::Level)
}

/// The most bits `level` lets the first access unit and each later one take, for pictures of
/// `macroblocks` at `fps`: `384 * Max(PicSizeInMbs, fR * MaxMBPS) / MinCR` bytes, and
/// `384 * MaxMBPS * (tr(n) - tr(n - 1)) / MinCR` (A.3.1).
fn au_bits(level: Level, fps: (u32, u32), macroblocks: u32) -> [f64; 2] {
	let (_, max_mbps, max_fps, _, min_cr) = LEVELS
		.into_iter()
		.find(|row| row.0 == level)
		.unwrap_or(LEVELS[LEVELS.len() - 1]);
	let (max_mbps, max_fps, min_cr) = (max_mbps as f64, max_fps as f64, min_cr as f64);
	let first = f64::from(macroblocks).max(max_mbps / max_fps);
	let later = max_mbps * f64::from(fps.1) / f64::from(fps.0);
	[first, later].map(|mbs| 8.0 * 384.0 * mbs / min_cr)
}

#[cfg(test)]
pub(crate) mod test;
