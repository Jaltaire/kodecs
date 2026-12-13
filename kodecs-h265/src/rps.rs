use crate::bits::BitReader;

use crate::bits::ensure;
use crate::{Error, Result};

/// The most pictures a reference picture set lists (A.4.2: `MaxDpbSize` is at most 16).
pub(crate) const MAX_PICS: usize = 16;

/// `st_ref_pic_set` (7.3.7), with the variables 7.4.8 derives from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShortTermRefPicSet {
	/// `inter_ref_pic_set_prediction_flag`.
	pub inter_ref_pic_set_prediction_flag: bool,
	/// `delta_idx_minus1`, present only in a slice header.
	pub delta_idx_minus1: u8,
	/// `delta_rps_sign`.
	pub delta_rps_sign: bool,
	/// `abs_delta_rps_minus1`.
	pub abs_delta_rps_minus1: u16,
	/// `NumNegativePics`.
	pub num_negative_pics: u8,
	/// `NumPositivePics`.
	pub num_positive_pics: u8,
	/// `UsedByCurrPicS0`.
	pub used_by_curr_pic_s0: [bool; MAX_PICS],
	/// `UsedByCurrPicS1`.
	pub used_by_curr_pic_s1: [bool; MAX_PICS],
	/// `DeltaPocS0`.
	pub delta_poc_s0: [i32; MAX_PICS],
	/// `DeltaPocS1`.
	pub delta_poc_s1: [i32; MAX_PICS],
	/// `NumDeltaPocs`.
	pub num_delta_pocs: u32,
}

impl ShortTermRefPicSet {
	/// Reads `st_ref_pic_set(st_rps_idx)` against the sets before it in `sets`, of which there
	/// are `num_short_term_ref_pic_sets` in the SPS, each listing at most `max_pics` pictures:
	/// `sps_max_dec_pic_buffering_minus1` of the highest sub-layer.
	pub(crate) fn read(
		r: &mut BitReader,
		sets: &[ShortTermRefPicSet],
		st_rps_idx: u8,
		num_short_term_ref_pic_sets: u8,
		max_pics: u8,
	) -> Result<Self> {
		let mut st = Self::default();
		if st_rps_idx != 0 {
			st.inter_ref_pic_set_prediction_flag = r.read_bit()?;
		}

		if st.inter_ref_pic_set_prediction_flag {
			if st_rps_idx == num_short_term_ref_pic_sets {
				st.delta_idx_minus1 = r.read_ue_max(u32::from(st_rps_idx) - 1)?;
			}
			st.delta_rps_sign = r.read_bit()?;
			st.abs_delta_rps_minus1 = r.read_ue_max((1 << 15) - 1)?;

			// (7-59) and (7-60).
			let ref_rps_idx = st_rps_idx - (st.delta_idx_minus1 + 1);
			let ref_st = sets
				.get(usize::from(ref_rps_idx))
				.ok_or(Error::Invalid("delta_idx_minus1"))?;
			let delta_rps = (1 - 2 * i32::from(st.delta_rps_sign)) * (i32::from(st.abs_delta_rps_minus1) + 1);

			let num_delta_pocs = ref_st.num_delta_pocs as usize;
			let mut used_by_curr_pic_flag = [false; MAX_PICS + 1];
			// Inferred set when not present.
			let mut use_delta_flag = [true; MAX_PICS + 1];
			for j in 0..=num_delta_pocs {
				used_by_curr_pic_flag[j] = r.read_bit()?;
				if !used_by_curr_pic_flag[j] {
					use_delta_flag[j] = r.read_bit()?;
				}
			}

			let negative = usize::from(ref_st.num_negative_pics);
			let positive = usize::from(ref_st.num_positive_pics);
			// Each candidate's dPoc and its index `j` into the flags: the reference's S0, its S1,
			// and deltaRps itself.
			let s0_ref = (0..negative).map(|j| (ref_st.delta_poc_s0[j] + delta_rps, j));
			let s1_ref = (0..positive).map(|j| (ref_st.delta_poc_s1[j] + delta_rps, negative + j));
			let own = std::iter::once((delta_rps, num_delta_pocs));
			let used = |(d_poc, j): (i32, usize)| use_delta_flag[j].then_some((d_poc, used_by_curr_pic_flag[j]));
			// 7.4.8 bounds the derived lists as it does the explicit ones, so each fills the
			// fixed arrays or is refused before overrunning them.
			let max_pics = usize::from(max_pics);
			// (7-61): S1 of the reference reversed, deltaRps itself, then its S0.
			let mut num_negative = 0;
			for (poc, used) in (s1_ref.clone().rev().chain(own.clone()).chain(s0_ref.clone()))
				.filter(|&(d_poc, _)| d_poc < 0)
				.filter_map(used)
			{
				ensure(num_negative < max_pics, "NumNegativePics")?;
				(st.delta_poc_s0[num_negative], st.used_by_curr_pic_s0[num_negative]) = (poc, used);
				num_negative += 1;
			}
			// (7-62): S0 of the reference reversed, deltaRps itself, then its S1.
			let mut num_positive = 0;
			for (poc, used) in (s0_ref.rev().chain(own).chain(s1_ref))
				.filter(|&(d_poc, _)| d_poc > 0)
				.filter_map(used)
			{
				ensure(num_negative + num_positive < max_pics, "NumPositivePics")?;
				(st.delta_poc_s1[num_positive], st.used_by_curr_pic_s1[num_positive]) = (poc, used);
				num_positive += 1;
			}
			(st.num_negative_pics, st.num_positive_pics) = (num_negative as u8, num_positive as u8);
		} else {
			st.num_negative_pics = r.read_ue_max(u32::from(max_pics))?;
			st.num_positive_pics = r.read_ue_max(u32::from(max_pics - st.num_negative_pics))?;

			// (7-63) to (7-66).
			let mut poc = 0;
			for i in 0..usize::from(st.num_negative_pics) {
				let delta_poc_s0_minus1 = r.read_ue_max::<i32>((1 << 15) - 1)?;
				poc -= delta_poc_s0_minus1 + 1;
				st.delta_poc_s0[i] = poc;
				st.used_by_curr_pic_s0[i] = r.read_bit()?;
			}
			let mut poc = 0;
			for i in 0..usize::from(st.num_positive_pics) {
				let delta_poc_s1_minus1 = r.read_ue_max::<i32>((1 << 15) - 1)?;
				poc += delta_poc_s1_minus1 + 1;
				st.delta_poc_s1[i] = poc;
				st.used_by_curr_pic_s1[i] = r.read_bit()?;
			}
		}

		st.num_delta_pocs = u32::from(st.num_negative_pics + st.num_positive_pics);
		Ok(st)
	}
}
