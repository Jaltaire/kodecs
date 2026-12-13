//! The sequence parameter set (7.3.2.1.1), its VUI (E.1.1) and HRD (E.1.2), and the level
//! limits (Table A-1) that bound what it implies.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::bits::{BitReader, Error};
use super::nal::NaluType;
use super::scaling::{self, Matrix};

/// The largest `MaxFS`, in macroblocks, of any level (6 to 6.2).
#[cfg(feature = "decode")]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_FS: u32 = 139264;
/// The largest `MaxDpbMbs` of any level (6 to 6.2).
#[cfg(verus_keep_ghost)]
#[verus_verify]
pub const MAX_DPB_MBS: u32 = 696320;

/// What a level allows (Table A-1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
	/// `MaxFS`: the most macroblocks in a frame.
	pub max_fs: u32,
	/// `MaxDpbMbs`: the most macroblocks the decoded picture buffer holds.
	pub max_dpb_mbs: u32,
	/// Maximum NAL CPB size in bytes (A.3.1 and Tables A-1 and A-2).
	pub max_nal_bytes: usize,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Limits {
	/// Every level's limits are within the largest level's.
	pub open spec fn wf(&self) -> bool {
		0 < self.max_fs <= MAX_FS && self.max_fs <= self.max_dpb_mbs <= MAX_DPB_MBS
	}
}
}

/// `profile_idc` (Annex A, G, H, and I).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Profile {
	/// Baseline, 66, which Constrained Baseline shares.
	Baseline,
	/// Main, 77.
	Main,
	/// Extended, 88.
	Extended,
	/// High, 100.
	High,
	/// High 10, 110.
	High10,
	/// High 4:2:2, 122.
	High422P,
	/// High 4:4:4 Predictive, 244.
	High444P,
	/// CAVLC 4:4:4 Intra, 44.
	Cavlc444Intra,
	/// Scalable Baseline, 83.
	ScalableBaseline,
	/// Scalable High, 86.
	ScalableHigh,
	/// Multiview High, 118.
	MultiviewHigh,
	/// Stereo High, 128.
	StereoHigh,
	/// MFC High, 134.
	MfcHigh,
	/// MFC Depth High, 135.
	MfcDepthHigh,
	/// Multiview Depth High, 138.
	MultiviewDepthHigh,
	/// Enhanced Multiview Depth High, 139.
	EnhancedMultiviewDepthHigh,
	/// A value no other variant names.
	Unknown(u8),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Profile {
	/// The profile `profile_idc` names.
	pub fn new(profile_idc: u8) -> Self {
		match profile_idc {
			66 => Self::Baseline,
			77 => Self::Main,
			88 => Self::Extended,
			100 => Self::High,
			110 => Self::High10,
			122 => Self::High422P,
			244 => Self::High444P,
			44 => Self::Cavlc444Intra,
			83 => Self::ScalableBaseline,
			86 => Self::ScalableHigh,
			118 => Self::MultiviewHigh,
			128 => Self::StereoHigh,
			134 => Self::MfcHigh,
			135 => Self::MfcDepthHigh,
			138 => Self::MultiviewDepthHigh,
			139 => Self::EnhancedMultiviewDepthHigh,
			other => Self::Unknown(other),
		}
	}

	/// The `profile_idc` value.
	pub fn value(self) -> u8 {
		match self {
			Self::Baseline => 66,
			Self::Main => 77,
			Self::Extended => 88,
			Self::High => 100,
			Self::High10 => 110,
			Self::High422P => 122,
			Self::High444P => 244,
			Self::Cavlc444Intra => 44,
			Self::ScalableBaseline => 83,
			Self::ScalableHigh => 86,
			Self::MultiviewHigh => 118,
			Self::StereoHigh => 128,
			Self::MfcHigh => 134,
			Self::MfcDepthHigh => 135,
			Self::MultiviewDepthHigh => 138,
			Self::EnhancedMultiviewDepthHigh => 139,
			Self::Unknown(value) => value,
		}
	}
}

/// `level_idc` (Table A-1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Level {
	/// Level 1b as the High profiles code it, 9. Baseline, Main, and Extended code 1b as
	/// [`Level::L1_1`] with `constraint_set3_flag` (A.3.1).
	L1B,
	/// Level 1.
	L1,
	/// Level 1.1, or 1b in Baseline, Main, and Extended with `constraint_set3_flag`.
	L1_1,
	/// Level 1.2.
	L1_2,
	/// Level 1.3.
	L1_3,
	/// Level 2.
	L2,
	/// Level 2.1.
	L2_1,
	/// Level 2.2.
	L2_2,
	/// Level 3.
	L3,
	/// Level 3.1.
	L3_1,
	/// Level 3.2.
	L3_2,
	/// Level 4.
	L4,
	/// Level 4.1.
	L4_1,
	/// Level 4.2.
	L4_2,
	/// Level 5.
	L5,
	/// Level 5.1.
	L5_1,
	/// Level 5.2.
	L5_2,
	/// Level 6.
	L6,
	/// Level 6.1.
	L6_1,
	/// Level 6.2.
	L6_2,
	/// A value no other variant names.
	Unknown(u8),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Level {
	/// The level `level_idc` names.
	pub fn new(level_idc: u8) -> Self {
		match level_idc {
			9 => Self::L1B,
			10 => Self::L1,
			11 => Self::L1_1,
			12 => Self::L1_2,
			13 => Self::L1_3,
			20 => Self::L2,
			21 => Self::L2_1,
			22 => Self::L2_2,
			30 => Self::L3,
			31 => Self::L3_1,
			32 => Self::L3_2,
			40 => Self::L4,
			41 => Self::L4_1,
			42 => Self::L4_2,
			50 => Self::L5,
			51 => Self::L5_1,
			52 => Self::L5_2,
			60 => Self::L6,
			61 => Self::L6_1,
			62 => Self::L6_2,
			other => Self::Unknown(other),
		}
	}

	/// The `level_idc` value.
	pub fn value(self) -> u8 {
		match self {
			Self::L1B => 9,
			Self::L1 => 10,
			Self::L1_1 => 11,
			Self::L1_2 => 12,
			Self::L1_3 => 13,
			Self::L2 => 20,
			Self::L2_1 => 21,
			Self::L2_2 => 22,
			Self::L3 => 30,
			Self::L3_1 => 31,
			Self::L3_2 => 32,
			Self::L4 => 40,
			Self::L4_1 => 41,
			Self::L4_2 => 42,
			Self::L5 => 50,
			Self::L5_1 => 51,
			Self::L5_2 => 52,
			Self::L6 => 60,
			Self::L6_1 => 61,
			Self::L6_2 => 62,
			Self::Unknown(value) => value,
		}
	}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Limits {
	/// The limits of `level`, which for [`Level::L1_1`] depends on the profile (level 1b, A.3.1).
	/// An unknown level, or [`Level::L1B`] in a profile that codes 1b otherwise, is `Range`.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		ensures
			r matches Ok(l) ==> l.wf(),
	))]
	pub fn new(profile: Profile, constraint_set3: bool, level: Level) -> Result<Limits, Error> {
		// A hand-built `Unknown` that holds a named value means that variant.
		let profile = Profile::new(profile.value());
		let level = Level::new(level.value());
		let level_1b_uses_constraint = matches!(profile, Profile::Baseline | Profile::Main | Profile::Extended);
		let (max_fs, max_dpb_mbs, max_cpb): (u32, u32, usize) = match level {
			Level::L1B if !level_1b_uses_constraint => (99, 396, 350),
			Level::L1 => (99, 396, 175),
			Level::L1_1 if constraint_set3 && level_1b_uses_constraint => (99, 396, 350),
			Level::L1_1 => (396, 900, 500),
			Level::L1_2 => (396, 2376, 1000),
			Level::L1_3 | Level::L2 => (396, 2376, 2000),
			Level::L2_1 => (792, 4752, 4000),
			Level::L2_2 => (1620, 8100, 4000),
			Level::L3 => (1620, 8100, 10000),
			Level::L3_1 => (3600, 18000, 14000),
			Level::L3_2 => (5120, 20480, 20000),
			Level::L4 => (8192, 32768, 25000),
			Level::L4_1 => (8192, 32768, 62500),
			Level::L4_2 => (8704, 34816, 62500),
			Level::L5 => (22080, 110400, 135000),
			Level::L5_1 | Level::L5_2 => (36864, 184320, 240000),
			Level::L6 => (139264, 696320, 240000),
			Level::L6_1 => (139264, 696320, 480000),
			Level::L6_2 => (139264, 696320, 800000),
			_ => return Err(Error::Range),
		};
		// cpbBrNalFactor in bits. Divide the product to retain the half byte per High unit.
		let factor = match profile {
			Profile::Baseline | Profile::Main | Profile::Extended => 1200,
			Profile::High10 => 3600,
			Profile::Cavlc444Intra | Profile::High422P | Profile::High444P => 4800,
			_ => 1500,
		};
		Ok(Limits {
			max_fs,
			max_dpb_mbs,
			max_nal_bytes: max_cpb * factor / 8,
		})
	}
}

/// How picture order counts are coded (8.2.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PicOrderCnt {
	/// Type 0: an LSB in every slice header.
	Lsb {
		/// `log2_max_pic_order_cnt_lsb_minus4 + 4`, in 4..=16.
		log2_max_lsb: u8,
	},
	/// Type 1: deltas from a cycle of expected offsets.
	Cycle {
		/// `delta_pic_order_always_zero_flag`.
		delta_always_zero: bool,
		/// `offset_for_non_ref_pic`.
		offset_for_non_ref_pic: i32,
		/// `offset_for_top_to_bottom_field`.
		offset_for_top_to_bottom_field: i32,
		/// `offset_for_ref_frame`, at most 255 of them.
		offset_for_ref_frame: Vec<i32>,
	},
	/// Type 2: output order is decoding order.
	Decode,
}

/// One coded picture buffer's HRD parameters (E.1.2).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cpb {
	/// `bit_rate_value_minus1`.
	pub bit_rate_value_minus1: u32,
	/// `cpb_size_value_minus1`.
	pub cpb_size_value_minus1: u32,
	/// `cbr_flag`.
	pub cbr: bool,
}

/// Hypothetical reference decoder parameters (E.1.2).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hrd {
	/// `bit_rate_scale`.
	pub bit_rate_scale: u8,
	/// `cpb_size_scale`.
	pub cpb_size_scale: u8,
	/// One per CPB, `cpb_cnt_minus1 + 1` of them: 1 to 32.
	pub cpbs: Vec<Cpb>,
	/// `initial_cpb_removal_delay_length_minus1`.
	pub initial_cpb_removal_delay_length_minus1: u8,
	/// `cpb_removal_delay_length_minus1`.
	pub cpb_removal_delay_length_minus1: u8,
	/// `dpb_output_delay_length_minus1`.
	pub dpb_output_delay_length_minus1: u8,
	/// `time_offset_length`.
	pub time_offset_length: u8,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Hrd {
	/// The CPB count is within 1..=32.
	pub open spec fn wf(&self) -> bool {
		1 <= self.cpbs.len() <= 32
	}
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Hrd {
	/// Whether both give the buffering period and picture timing SEI fields the same widths.
	fn same_lengths(&self, other: &Hrd) -> bool {
		self.initial_cpb_removal_delay_length_minus1 == other.initial_cpb_removal_delay_length_minus1
			&& self.cpb_removal_delay_length_minus1 == other.cpb_removal_delay_length_minus1
			&& self.dpb_output_delay_length_minus1 == other.dpb_output_delay_length_minus1
			&& self.time_offset_length == other.time_offset_length
	}

	/// The CPB count of an HRD that may be absent, zero then.
	fn cpb_count(hrd: &Option<Hrd>) -> usize {
		match hrd {
			Some(hrd) => hrd.cpbs.len(),
			None => 0,
		}
	}

	#[cfg_attr(verus_keep_ghost, verus_spec(res =>
		requires
			old(r).wf(),
		ensures
			final(r).wf(),
			res matches Ok(h) ==> h.wf(),
	))]
	fn parse(r: &mut BitReader) -> Result<Hrd, Error> {
		let count = r.read_ue_max(31)? + 1;
		let bit_rate_scale = r.read_bits(4)? as u8;
		let cpb_size_scale = r.read_bits(4)? as u8;
		let mut cpbs: Vec<Cpb> = Vec::new();
		let mut i: u32 = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				r.wf(),
				count <= 32,
				i <= count,
				cpbs.len() == i,
			decreases count - i,
		))]
		while i < count {
			let bit_rate_value_minus1 = r.read_ue()?;
			let cpb_size_value_minus1 = r.read_ue()?;
			let cbr = r.flag()?;
			cpbs.push(Cpb {
				bit_rate_value_minus1,
				cpb_size_value_minus1,
				cbr,
			});
			i += 1;
		}
		Ok(Hrd {
			bit_rate_scale,
			cpb_size_scale,
			cpbs,
			initial_cpb_removal_delay_length_minus1: r.read_bits(5)? as u8,
			cpb_removal_delay_length_minus1: r.read_bits(5)? as u8,
			dpb_output_delay_length_minus1: r.read_bits(5)? as u8,
			time_offset_length: r.read_bits(5)? as u8,
		})
	}
}

/// `video_signal_type` (E.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoSignal {
	/// `video_format`.
	pub video_format: u8,
	/// `video_full_range_flag`.
	pub full_range: bool,
	/// The colour description, when present.
	pub colour: Option<Colour>,
}

/// `colour_description` (E.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
	/// `colour_primaries`.
	pub primaries: u8,
	/// `transfer_characteristics`.
	pub transfer: u8,
	/// `matrix_coefficients`.
	pub matrix: u8,
}

/// `aspect_ratio_info` (E.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AspectRatio {
	/// `aspect_ratio_idc`.
	pub idc: u8,
	/// `sar_width`, when `idc` is 255 (`Extended_SAR`), else 0.
	pub sar_width: u16,
	/// `sar_height`, when `idc` is 255, else 0.
	pub sar_height: u16,
}

/// `timing_info` (E.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
	/// `num_units_in_tick`, never zero.
	pub num_units_in_tick: u32,
	/// `time_scale`, never zero.
	pub time_scale: u32,
	/// `fixed_frame_rate_flag`.
	pub fixed_frame_rate: bool,
}

/// `bitstream_restriction` (E.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restriction {
	/// `motion_vectors_over_pic_boundaries_flag`.
	pub motion_vectors_over_pic_boundaries: bool,
	/// `max_bytes_per_pic_denom`, up to 16.
	pub max_bytes_per_pic_denom: u8,
	/// `max_bits_per_mb_denom`, up to 16.
	pub max_bits_per_mb_denom: u8,
	/// `log2_max_mv_length_horizontal`, up to 16.
	pub log2_max_mv_length_horizontal: u8,
	/// `log2_max_mv_length_vertical`, up to 16.
	pub log2_max_mv_length_vertical: u8,
	/// `max_num_reorder_frames`, up to `max_dec_frame_buffering`.
	pub max_num_reorder_frames: u8,
	/// `max_dec_frame_buffering`, from `max_num_ref_frames` to 16, and to `MaxDpbFrames` within
	/// the level.
	pub max_dec_frame_buffering: u8,
}

/// Video usability information (E.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vui {
	/// `aspect_ratio_info`, when present.
	pub aspect_ratio: Option<AspectRatio>,
	/// `overscan_appropriate_flag`.
	pub overscan_appropriate: Option<bool>,
	/// `video_signal_type`.
	pub video_signal: Option<VideoSignal>,
	/// `chroma_sample_loc_type_top_field` and `_bottom_field`, each up to 5.
	pub chroma_loc: Option<[u8; 2]>,
	/// `timing_info`.
	pub timing: Option<Timing>,
	/// `nal_hrd_parameters`.
	pub nal_hrd: Option<Hrd>,
	/// `vcl_hrd_parameters`.
	pub vcl_hrd: Option<Hrd>,
	/// `low_delay_hrd_flag`, false without either HRD.
	pub low_delay_hrd: bool,
	/// `pic_struct_present_flag`.
	pub pic_struct_present: bool,
	/// `bitstream_restriction`.
	pub restriction: Option<Restriction>,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Vui {
	/// Each HRD is well formed, and the buffering fits the largest DPB.
	pub open spec fn wf(&self) -> bool {
		&&& self.nal_hrd matches Some(h) ==> h.wf()
		&&& self.vcl_hrd matches Some(h) ==> h.wf()
		&&& self.restriction matches Some(b) ==> b.max_dec_frame_buffering <= 16
	}

}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Vui {
	#[cfg_attr(verus_keep_ghost, verus_spec(res =>
		requires
			old(r).wf(),
		ensures
			final(r).wf(),
			res matches Ok(v) ==> v.wf(),
	))]
	fn parse(r: &mut BitReader) -> Result<Vui, Error> {
		let aspect_ratio = if r.flag()? {
			let idc = r.read_bits(8)? as u8;
			if idc == 255 {
				let sar_width = r.read_bits(16)? as u16;
				Some(AspectRatio {
					idc,
					sar_width,
					sar_height: r.read_bits(16)? as u16,
				})
			} else {
				Some(AspectRatio {
					idc,
					sar_width: 0,
					sar_height: 0,
				})
			}
		} else {
			None
		};
		let overscan_appropriate = if r.flag()? { Some(r.flag()?) } else { None };
		let video_signal = if r.flag()? {
			let video_format = r.read_bits(3)? as u8;
			let full_range = r.flag()?;
			let colour = if r.flag()? {
				let primaries = r.read_bits(8)? as u8;
				let transfer = r.read_bits(8)? as u8;
				Some(Colour {
					primaries,
					transfer,
					matrix: r.read_bits(8)? as u8,
				})
			} else {
				None
			};
			Some(VideoSignal {
				video_format,
				full_range,
				colour,
			})
		} else {
			None
		};
		let chroma_loc = if r.flag()? {
			let top = r.read_ue_max(5)? as u8;
			Some([top, r.read_ue_max(5)? as u8])
		} else {
			None
		};
		let timing = if r.flag()? {
			let num_units_in_tick = r.read_bits(32)?;
			let time_scale = r.read_bits(32)?;
			if num_units_in_tick == 0 || time_scale == 0 {
				return Err(Error::Range);
			}
			Some(Timing {
				num_units_in_tick,
				time_scale,
				fixed_frame_rate: r.flag()?,
			})
		} else {
			None
		};
		let nal_hrd = if r.flag()? { Some(Hrd::parse(r)?) } else { None };
		let vcl_hrd = if r.flag()? { Some(Hrd::parse(r)?) } else { None };
		let low_delay_hrd = if nal_hrd.is_some() || vcl_hrd.is_some() {
			r.flag()?
		} else {
			false
		};
		// Both HRDs give the SEI field widths alike, and low delay allows one CPB each (E.2.2).
		let lengths_differ = match (&nal_hrd, &vcl_hrd) {
			(Some(nal), Some(vcl)) => !nal.same_lengths(vcl),
			_ => false,
		};
		if lengths_differ || (low_delay_hrd && (Hrd::cpb_count(&nal_hrd) > 1 || Hrd::cpb_count(&vcl_hrd) > 1)) {
			return Err(Error::Range);
		}
		let pic_struct_present = r.flag()?;
		let restriction = if r.flag()? {
			let motion_vectors_over_pic_boundaries = r.flag()?;
			let max_bytes_per_pic_denom = r.read_ue_max(16)? as u8;
			let max_bits_per_mb_denom = r.read_ue_max(16)? as u8;
			let log2_max_mv_length_horizontal = r.read_ue_max(16)? as u8;
			let log2_max_mv_length_vertical = r.read_ue_max(16)? as u8;
			// The caller checks it against max_num_ref_frames, and check_decoder_scope against
			// the DPB.
			let max_num_reorder_frames = r.read_ue_max(16)? as u8;
			let max_dec_frame_buffering = r.read_ue_max(16)? as u8;
			Some(Restriction {
				motion_vectors_over_pic_boundaries,
				max_bytes_per_pic_denom,
				max_bits_per_mb_denom,
				log2_max_mv_length_horizontal,
				log2_max_mv_length_vertical,
				max_num_reorder_frames,
				max_dec_frame_buffering,
			})
		} else {
			None
		};
		Ok(Vui {
			aspect_ratio,
			overscan_appropriate,
			video_signal,
			chroma_loc,
			timing,
			nal_hrd,
			vcl_hrd,
			low_delay_hrd,
			pic_struct_present,
			restriction,
		})
	}
}

/// `frame_cropping`, in luma samples (7.4.2.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
	/// Columns cropped from the left.
	pub left: u32,
	/// Columns cropped from the right.
	pub right: u32,
	/// Rows cropped from the top.
	pub top: u32,
	/// Rows cropped from the bottom.
	pub bottom: u32,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok((a, b)) ==> a + b < extent,))]
fn crop_axis(first: u32, last: u32, unit: u32, extent: u32) -> Result<(u32, u32), Error> {
	let first = first.checked_mul(unit).ok_or(Error::Range)?;
	let last = last.checked_mul(unit).ok_or(Error::Range)?;
	if first >= extent || last >= extent - first {
		return Err(Error::Range);
	}
	Ok((first, last))
}

/// Catalog and timing fields from an SPS, including field-coded pictures.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpsMetadata {
	/// `profile_idc`.
	pub profile: Profile,
	/// Constraint flags in bits 7 through 2.
	pub constraint_flags: u8,
	/// `level_idc`.
	pub level: Level,
	/// Sequence parameter set ID.
	pub id: u8,
	/// Width after cropping, in luma samples.
	pub width: u32,
	/// Frame height after cropping, in luma samples.
	pub height: u32,
	/// Whether the stream codes every picture as a frame.
	pub frame_mbs_only: bool,
	/// Frame number width in bits.
	pub log2_max_frame_num: u8,
	/// Picture order count syntax used for timestamp reconstruction.
	pub pic_order_cnt: PicOrderCnt,
	/// Optional VUI, or the syntax error after the valid SPS prefix.
	pub vui: Result<Option<Vui>, Error>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl SpsMetadata {
	/// Reads catalog fields independently of decoder admission, retaining them on a VUI error.
	pub fn parse(nal: &[u8], max_bytes: usize) -> Result<Self, Error> {
		let unit = super::nal::Nalu::new(nal, max_bytes)?;
		if unit.header.type_ != NaluType::Sps {
			return Err(Error::Range);
		}
		let (rbsp, status) = super::bits::unescape_prefix(unit.payload);
		let reader = match status {
			Ok(()) => BitReader::rbsp(&rbsp, false),
			Err(err) => Err(err),
		};
		let (mut r, tail) = match reader {
			Ok(reader) => (reader, Ok(())),
			// With a damaged tail, the prefix ends on data rather than a known stop bit.
			Err(err) => (BitReader::new(&rbsp)?, Err(err)),
		};
		let (profile, constraint_flags, level) = profile_level(&mut r)?;
		let sps = Prefix::parse(&mut r, profile)?;
		let vui = match (r.flag(), tail) {
			(Ok(present), Ok(())) => Vui::optional(&mut r, present),
			(Err(err), _) | (_, Err(err)) => Err(err),
		};
		let mut width = 16 * sps.width_mbs;
		let mut height = 16 * sps.height_mbs;
		if let Some(crop) = sps.crop {
			width -= crop.left + crop.right;
			height -= crop.top + crop.bottom;
		}
		Ok(Self {
			profile,
			constraint_flags,
			level,
			id: sps.id,
			width,
			height,
			frame_mbs_only: sps.frame_mbs_only,
			log2_max_frame_num: sps.log2_max_frame_num,
			pic_order_cnt: sps.pic_order_cnt,
			vui,
		})
	}
}

/// A sequence parameter set (7.3.2.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sps {
	/// `profile_idc`.
	pub profile: Profile,
	/// `constraint_set0_flag` to `constraint_set5_flag` in bits 7 to 2, and `reserved_zero_2bits`.
	pub constraint_flags: u8,
	/// `level_idc`.
	pub level: Level,
	/// The level's limits, or level 6.2's when Table A-1 has no such level for the profile.
	pub limits: Limits,
	/// `seq_parameter_set_id`, up to 31.
	pub id: u8,
	/// `chroma_format_idc`: 0 monochrome, 1 4:2:0, 2 4:2:2, or 3 4:4:4.
	pub chroma_format_idc: u8,
	/// `separate_colour_plane_flag`: 4:4:4 coded as three monochrome planes.
	pub separate_colour_plane: bool,
	/// `bit_depth_luma_minus8 + 8`, in 8..=14.
	pub bit_depth_luma: u8,
	/// `bit_depth_chroma_minus8 + 8`, in 8..=14.
	pub bit_depth_chroma: u8,
	/// `qpprime_y_zero_transform_bypass_flag`: lossless macroblocks at QP'Y 0.
	pub transform_bypass: bool,
	/// The scaling lists, after fall-back rule A (Table 7-2); flat when absent.
	pub scaling: Option<Matrix>,
	/// `log2_max_frame_num_minus4 + 4`, in 4..=16.
	pub log2_max_frame_num: u8,
	/// `pic_order_cnt_type` and what it brings.
	pub pic_order_cnt: PicOrderCnt,
	/// `max_num_ref_frames`, up to 16, the most any level's DPB holds.
	pub max_num_ref_frames: u8,
	/// `gaps_in_frame_num_value_allowed_flag`.
	pub gaps_in_frame_num_allowed: bool,
	/// `PicWidthInMbs`.
	pub width_mbs: u32,
	/// `FrameHeightInMbs`: a frame's height, both fields when interlaced.
	pub height_mbs: u32,
	/// `frame_mbs_only_flag`: false when pictures may be fields or MBAFF frames.
	pub frame_mbs_only: bool,
	/// `mb_adaptive_frame_field_flag`: frames may mix frame and field macroblock pairs.
	pub mb_adaptive_frame_field: bool,
	/// `direct_8x8_inference_flag`.
	pub direct_8x8_inference: bool,
	/// `frame_cropping`, when present.
	pub crop: Option<Crop>,
	/// `vui_parameters`, when present.
	pub vui: Option<Vui>,
	/// `MaxDpbFrames` (A.3.1): how many frames the decoded picture buffer holds.
	pub max_dpb_frames: u8,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Sps {
	/// What the parser guarantees: every size the SPS implies is within the largest level's.
	pub open spec fn wf(&self) -> bool {
		let fs = self.width_mbs * self.height_mbs;
		&&& self.limits.wf()
		&&& self.width_mbs <= 1055 && self.height_mbs <= 1055
		&&& self.crop matches Some(c) ==> c.left + c.right < 16 * self.width_mbs && c.top + c.bottom < 16 * self.height_mbs
		&&& self.id <= 31
		&&& self.chroma_format_idc <= 3
		&&& 8 <= self.bit_depth_luma <= 14 && 8 <= self.bit_depth_chroma <= 14
		&&& 4 <= self.log2_max_frame_num <= 16
		&&& self.pic_order_cnt matches PicOrderCnt::Lsb { log2_max_lsb } ==> 4 <= log2_max_lsb <= 16
		&&& self.pic_order_cnt matches PicOrderCnt::Cycle { offset_for_ref_frame, .. }
			==> offset_for_ref_frame.len() <= 255
		&&& 1 <= self.width_mbs && 1 <= self.height_mbs
		&&& !self.frame_mbs_only ==> self.height_mbs % 2 == 0
		&&& fs <= self.limits.max_fs
		&&& 1 <= self.max_dpb_frames <= 16
		&&& self.max_dpb_frames * fs <= self.limits.max_dpb_mbs
		&&& self.max_num_ref_frames <= 16
		&&& self.scaling matches Some(m) ==> m.fits(self.chroma_format_idc == 3)
		&&& self.vui matches Some(v) ==> v.wf()
		&&& self.vui matches Some(v) ==> (v.restriction matches Some(b) ==> {
			&&& self.max_num_ref_frames <= b.max_dec_frame_buffering <= 16
			&&& b.max_num_reorder_frames <= b.max_dec_frame_buffering
		})
	}

	/// `PicSizeInMbs` for a frame.
	pub open spec fn frame_mbs(&self) -> int {
		self.width_mbs * self.height_mbs
	}

	/// The decoded picture buffer, in macroblocks, never exceeds the largest level's.
	pub proof fn lemma_dpb_bounded(&self)
		requires
			self.wf(),
		ensures
			self.max_dpb_frames * self.frame_mbs() <= MAX_DPB_MBS,
			self.frame_mbs() <= MAX_FS,
			self.width_mbs <= 1055,
			self.height_mbs <= 1055,
	{
	}
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Sps {
	/// Parses one SPS NAL unit, starting at its header byte.
	#[cfg_attr(verus_keep_ghost, verus_spec(res => ensures res matches Ok(sps) ==> sps.wf(),))]
	pub fn parse(nal: &[u8], max_bytes: usize) -> Result<Self, Error> {
		let unit = super::nal::Nalu::new(nal, max_bytes)?;
		if unit.header.type_ != NaluType::Sps {
			return Err(Error::Range);
		}
		let rbsp = super::bits::unescape(unit.payload, max_bytes)?;
		Self::from_rbsp(&rbsp)
	}

	/// Parses an SPS RBSP, refusing a frame larger than its level allows, or than level 6.2 allows
	/// when Table A-1 has no such level for the profile.
	#[cfg_attr(verus_keep_ghost, verus_spec(res =>
		ensures
			res matches Ok(sps) ==> sps.wf(),
	))]
	pub(super) fn from_rbsp(rbsp: &[u8]) -> Result<Sps, Error> {
		let mut reader = BitReader::rbsp(rbsp, false)?;
		let (profile, constraint_flags, level) = profile_level(&mut reader)?;
		let limits = match Limits::new(profile, constraint_flags & 0x10 != 0, level) {
			Ok(limits) => limits,
			Err(_) => Limits::new(profile, false, Level::L6_2)?,
		};
		let p = Prefix::parse(&mut reader, profile)?;
		let width_mbs = p.width_mbs;
		let height_mbs = p.height_mbs;
		proof! {
			assert(width_mbs * height_mbs <= 1055 * 1055 && width_mbs * height_mbs >= 1)
				by (nonlinear_arith)
				requires
					1 <= width_mbs <= 1055,
					1 <= height_mbs <= 1055,
			;
		}
		let fs = width_mbs * height_mbs;
		// The frame fits its level, and the references fit any level's DPB, 16 frames at most (A.3.1).
		if fs > limits.max_fs || p.max_num_ref_frames > 16 {
			return Err(Error::Level);
		}
		// MaxDpbFrames = Min(MaxDpbMbs / (PicWidthInMbs * FrameHeightInMbs), 16) (A.3.1).
		let by_level = limits.max_dpb_mbs / fs;
		let max_dpb_frames = if by_level < 16 { by_level } else { 16 };
		proof! {
			assert(max_dpb_frames * fs <= limits.max_dpb_mbs) by (nonlinear_arith)
				requires
					fs > 0,
					by_level == limits.max_dpb_mbs / fs,
					max_dpb_frames <= by_level,
			;
			assert(by_level >= 1) by (nonlinear_arith)
				requires
					fs > 0,
					fs <= limits.max_fs,
					limits.max_fs <= limits.max_dpb_mbs,
					by_level == limits.max_dpb_mbs / fs,
			;
		}
		let present = reader.flag()?;
		let vui = Vui::optional(&mut reader, present)?;
		if let Some(v) = &vui {
			match v.restriction {
				// The buffer holds the references (E.2.1); the decoder checks it against the level.
				Some(b) if (b.max_dec_frame_buffering as u32) < p.max_num_ref_frames => {
					return Err(Error::Level);
				}
				_ => {}
			}
		}
		Ok(Self {
			profile,
			constraint_flags,
			level,
			limits,
			id: p.id,
			chroma_format_idc: p.chroma_format_idc,
			separate_colour_plane: p.separate_colour_plane,
			bit_depth_luma: p.bit_depth_luma,
			bit_depth_chroma: p.bit_depth_chroma,
			transform_bypass: p.transform_bypass,
			scaling: p.scaling,
			log2_max_frame_num: p.log2_max_frame_num,
			pic_order_cnt: p.pic_order_cnt,
			max_num_ref_frames: p.max_num_ref_frames as u8,
			gaps_in_frame_num_allowed: p.gaps_in_frame_num_allowed,
			width_mbs,
			height_mbs,
			frame_mbs_only: p.frame_mbs_only,
			mb_adaptive_frame_field: p.mb_adaptive_frame_field,
			direct_8x8_inference: p.direct_8x8_inference,
			crop: p.crop,
			vui,
			max_dpb_frames: max_dpb_frames as u8,
		})
	}

	/// `ChromaArrayType`: `chroma_format_idc`, or 0 for separate colour planes (7.4.2.1.1).
	pub fn chroma_array_type(&self) -> u8 {
		if self.separate_colour_plane {
			0
		} else {
			self.chroma_format_idc
		}
	}

	/// Checks that kodecs-h264's decoder scope covers this sequence: progressive 8-bit 4:2:0
	/// without transform bypass, within the limits of a level Table A-1 has. The parser takes
	/// more, so a decoder calls this before decoding a sequence. Returns `Unsupported` outside
	/// that scope, `Range` for a level Table A-1 lacks for the profile, such as `level_idc` 9
	/// outside the High profiles, and `Level` over the level's limits.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires self.wf(),))]
	pub fn check_decoder_scope(&self) -> Result<(), Error> {
		if !self.frame_mbs_only
			|| self.chroma_format_idc != 1
			|| self.bit_depth_luma != 8
			|| self.bit_depth_chroma != 8
			|| self.transform_bypass
		{
			return Err(Error::Unsupported);
		}
		let limits = Limits::new(self.profile, self.constraint_flags & 0x10 != 0, self.level)?;
		// PicWidthInMbs and FrameHeightInMbs are each at most Sqrt(MaxFS * 8) (A.3.1), and the
		// references and the declared buffering fit the level's DPB (E.2.1).
		let buffering = match &self.vui {
			Some(Vui {
				restriction: Some(b), ..
			}) => b.max_dec_frame_buffering,
			_ => 0,
		};
		let (width, height) = (self.width_mbs, self.height_mbs);
		proof! {
			assert(width * width <= 1055 * 1055 && height * height <= 1055 * 1055) by (nonlinear_arith)
				requires
					width <= 1055,
					height <= 1055,
			;
		}
		if width * width > 8 * limits.max_fs
			|| height * height > 8 * limits.max_fs
			|| self.max_num_ref_frames > self.max_dpb_frames
			|| buffering > self.max_dpb_frames
		{
			return Err(Error::Level);
		}
		Ok(())
	}
}

/// Codec identification precedes all profile-dependent SPS syntax (7.3.2.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(requires old(r).wf(), ensures final(r).wf(),))]
fn profile_level(r: &mut BitReader) -> Result<(Profile, u8, Level), Error> {
	let profile = Profile::new(r.read_bits(8)? as u8);
	let constraint_flags = r.read_bits(8)? as u8;
	let level = Level::new(r.read_bits(8)? as u8);
	Ok((profile, constraint_flags, level))
}

/// Whether `profile` brings `chroma_format_idc`, the bit depths, and the scaling matrix
/// (7.3.2.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) fn chroma_format_present(profile: Profile) -> bool {
	matches!(
		profile,
		Profile::High
			| Profile::High10
			| Profile::High422P
			| Profile::High444P
			| Profile::Cavlc444Intra
			| Profile::ScalableBaseline
			| Profile::ScalableHigh
			| Profile::MultiviewHigh
			| Profile::StereoHigh
			| Profile::MultiviewDepthHigh
			| Profile::EnhancedMultiviewDepthHigh
			| Profile::MfcHigh
			| Profile::MfcDepthHigh
	)
}

/// Fields before the VUI, prior to profile and level admission.
#[cfg_attr(verus_keep_ghost, verus_verify)]
struct Prefix {
	id: u8,
	chroma_format_idc: u8,
	separate_colour_plane: bool,
	bit_depth_luma: u8,
	bit_depth_chroma: u8,
	transform_bypass: bool,
	scaling: Option<Matrix>,
	log2_max_frame_num: u8,
	pic_order_cnt: PicOrderCnt,
	max_num_ref_frames: u32,
	gaps_in_frame_num_allowed: bool,
	width_mbs: u32,
	height_mbs: u32,
	frame_mbs_only: bool,
	mb_adaptive_frame_field: bool,
	direct_8x8_inference: bool,
	crop: Option<Crop>,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Prefix {
	spec fn wf(&self) -> bool {
		&&& 1 <= self.width_mbs <= 1055 && 1 <= self.height_mbs <= 1055
		&&& !self.frame_mbs_only ==> self.height_mbs % 2 == 0
		&&& self.crop matches Some(c) ==> c.left + c.right < 16 * self.width_mbs && c.top + c.bottom < 16 * self.height_mbs
		&&& self.id <= 31 && 4 <= self.log2_max_frame_num <= 16
		&&& self.chroma_format_idc <= 3
		&&& 8 <= self.bit_depth_luma <= 14 && 8 <= self.bit_depth_chroma <= 14
		&&& self.pic_order_cnt matches PicOrderCnt::Lsb { log2_max_lsb } ==> 4 <= log2_max_lsb <= 16
		&&& self.pic_order_cnt matches PicOrderCnt::Cycle { offset_for_ref_frame, .. } ==> offset_for_ref_frame.len() <= 255
		&&& self.scaling matches Some(m) ==> m.fits(self.chroma_format_idc == 3)
	}
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Prefix {
	#[cfg_attr(verus_keep_ghost, verus_spec(res => requires old(r).wf(), ensures
		final(r).wf(), res matches Ok(s) ==> s.wf(),
	))]
	fn parse(r: &mut BitReader, profile: Profile) -> Result<Self, Error> {
		let id = r.read_ue_max(31)? as u8;

		// Profiles without this syntax are 8-bit 4:2:0 with flat scaling (7.4.2.1.1).
		let mut chroma_format_idc: u32 = 1;
		let mut separate_colour_plane = false;
		let mut bit_depth_luma: u32 = 8;
		let mut bit_depth_chroma: u32 = 8;
		let mut transform_bypass = false;
		let mut scaling = None;
		if chroma_format_present(profile) {
			chroma_format_idc = r.read_ue_max(3)?;
			separate_colour_plane = chroma_format_idc == 3 && r.flag()?;
			bit_depth_luma = r.read_ue_max(6)? + 8;
			bit_depth_chroma = r.read_ue_max(6)? + 8;
			transform_bypass = r.flag()?;
			if r.flag()? {
				// 4:4:4 adds four 8x8 chroma lists (7.3.2.1.1).
				let count = if chroma_format_idc == 3 { 12 } else { 8 };
				scaling = Some(scaling::parse(r, count, chroma_format_idc == 3, None)?);
			}
		}
		let chroma_array_type = if separate_colour_plane { 0 } else { chroma_format_idc };

		let log2_max_frame_num = (r.read_ue_max(12)? + 4) as u8;
		let pic_order_cnt = match r.read_ue_max(2)? {
			0 => PicOrderCnt::Lsb {
				log2_max_lsb: (r.read_ue_max(12)? + 4) as u8,
			},
			1 => {
				let delta_always_zero = r.flag()?;
				let offset_for_non_ref_pic = r.read_se()?;
				let offset_for_top_to_bottom_field = r.read_se()?;
				let count = r.read_ue_max(255)?;
				let mut offset_for_ref_frame: Vec<i32> = Vec::new();
				let mut i: u32 = 0;
				#[cfg_attr(verus_keep_ghost, verus_spec(
					invariant
						r.wf(),
						count <= 255,
						i <= count,
						offset_for_ref_frame.len() == i,
					decreases count - i,
				))]
				while i < count {
					offset_for_ref_frame.push(r.read_se()?);
					i += 1;
				}
				PicOrderCnt::Cycle {
					delta_always_zero,
					offset_for_non_ref_pic,
					offset_for_top_to_bottom_field,
					offset_for_ref_frame,
				}
			}
			_ => PicOrderCnt::Decode,
		};

		let max_num_ref_frames = r.read_ue()?;
		let gaps_in_frame_num_allowed = r.flag()?;
		// Wider than any level allows: PicWidthInMbs * PicWidthInMbs <= 8 * MaxFS (A.3.1).
		let width_minus1 = r.read_ue()?;
		let height_minus1 = r.read_ue()?;
		if width_minus1 > 1054 || height_minus1 > 1054 {
			return Err(Error::Level);
		}
		let width_mbs = width_minus1 + 1;
		let frame_mbs_only = r.flag()?;
		let mb_adaptive_frame_field = !frame_mbs_only && r.flag()?;
		// A map unit is a macroblock, or a pair of them when pictures may be fields (7.4.2.1.1).
		let map_unit_height: u32 = if frame_mbs_only { 1 } else { 2 };
		let height_mbs = (height_minus1 + 1) * map_unit_height;
		if height_mbs > 1055 {
			return Err(Error::Level);
		}
		let direct_8x8_inference = r.flag()?;

		let crop = if r.flag()? {
			let left = r.read_ue()?;
			let right = r.read_ue()?;
			let top = r.read_ue()?;
			let bottom = r.read_ue()?;
			// Crop units are one chroma sample wide and one map unit high (7.4.2.1.1).
			let x = if chroma_array_type == 1 || chroma_array_type == 2 {
				2u32
			} else {
				1
			};
			let y = if chroma_array_type == 1 {
				2 * map_unit_height
			} else {
				map_unit_height
			};
			let (left, right) = crop_axis(left, right, x, 16 * width_mbs)?;
			let (top, bottom) = crop_axis(top, bottom, y, 16 * height_mbs)?;
			Some(Crop {
				left,
				right,
				top,
				bottom,
			})
		} else {
			None
		};

		Ok(Self {
			id,
			chroma_format_idc: chroma_format_idc as u8,
			separate_colour_plane,
			bit_depth_luma: bit_depth_luma as u8,
			bit_depth_chroma: bit_depth_chroma as u8,
			transform_bypass,
			scaling,
			log2_max_frame_num,
			pic_order_cnt,
			max_num_ref_frames,
			gaps_in_frame_num_allowed,
			width_mbs,
			height_mbs,
			frame_mbs_only,
			mb_adaptive_frame_field,
			direct_8x8_inference,
			crop,
		})
	}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Vui {
	#[cfg_attr(verus_keep_ghost, verus_spec(res => requires old(r).wf(), ensures
		final(r).wf(),
		res matches Ok(Some(v)) ==> v.wf() && (v.restriction matches Some(b) ==> {
			b.max_num_reorder_frames <= b.max_dec_frame_buffering
		}),
	))]
	fn optional(r: &mut BitReader, present: bool) -> Result<Option<Vui>, Error> {
		let vui = if present {
			let vui = Vui::parse(r)?;
			match vui.restriction {
				Some(b) if b.max_num_reorder_frames > b.max_dec_frame_buffering => {
					return Err(Error::Level);
				}
				_ => {}
			}
			Some(vui)
		} else {
			None
		};

		if r.more_data() {
			return Err(Error::Range);
		}

		Ok(vui)
	}
}
