use crate::bits::{BitReader, ceil_log2, ensure, epb_before};
use crate::rps::{MAX_PICS, ShortTermRefPicSet};
use crate::{Error, Nalu, Pps, Result};

/// The most entries a reference picture list holds (7.4.7.1).
const MAX_REF_IDX_ACTIVE: usize = 15;

/// `slice_type` (Table 7-7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SliceType {
	/// B: intra, uni-, and bi-prediction.
	B = 0,
	/// P: intra and uni-prediction.
	#[default]
	P = 1,
	/// I: intra prediction only.
	I = 2,
}

impl SliceType {
	/// Whether this is a P slice.
	pub fn is_p(&self) -> bool {
		*self == Self::P
	}

	/// Whether this is a B slice.
	pub fn is_b(&self) -> bool {
		*self == Self::B
	}

	/// Whether this is an I slice.
	pub fn is_i(&self) -> bool {
		*self == Self::I
	}
}

/// `ref_pic_lists_modification` (7.3.6.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RefPicListModification {
	/// `ref_pic_list_modification_flag_l0`.
	pub ref_pic_list_modification_flag_l0: bool,
	/// `list_entry_l0[i]`.
	pub list_entry_l0: Vec<u32>,
	/// `ref_pic_list_modification_flag_l1`.
	pub ref_pic_list_modification_flag_l1: bool,
	/// `list_entry_l1[i]`.
	pub list_entry_l1: Vec<u32>,
}

/// `pred_weight_table` (7.3.6.3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PredWeightTable {
	/// `luma_log2_weight_denom`.
	pub luma_log2_weight_denom: u8,
	/// `delta_chroma_log2_weight_denom`.
	pub delta_chroma_log2_weight_denom: i8,
	/// `ChromaLog2WeightDenom`.
	pub chroma_log2_weight_denom: u8,
	/// `luma_weight_l0_flag[i]`.
	pub luma_weight_l0_flag: [bool; MAX_REF_IDX_ACTIVE],
	/// `chroma_weight_l0_flag[i]`.
	pub chroma_weight_l0_flag: [bool; MAX_REF_IDX_ACTIVE],
	/// `delta_luma_weight_l0[i]`.
	pub delta_luma_weight_l0: [i8; MAX_REF_IDX_ACTIVE],
	/// `luma_offset_l0[i]`.
	pub luma_offset_l0: [i16; MAX_REF_IDX_ACTIVE],
	/// `delta_chroma_weight_l0[i][j]`, Cb then Cr.
	pub delta_chroma_weight_l0: [[i8; 2]; MAX_REF_IDX_ACTIVE],
	/// `delta_chroma_offset_l0[i][j]`, Cb then Cr.
	pub delta_chroma_offset_l0: [[i32; 2]; MAX_REF_IDX_ACTIVE],
	/// `luma_weight_l1_flag[i]`.
	pub luma_weight_l1_flag: [bool; MAX_REF_IDX_ACTIVE],
	/// `chroma_weight_l1_flag[i]`.
	pub chroma_weight_l1_flag: [bool; MAX_REF_IDX_ACTIVE],
	/// `delta_luma_weight_l1[i]`.
	pub delta_luma_weight_l1: [i8; MAX_REF_IDX_ACTIVE],
	/// `luma_offset_l1[i]`.
	pub luma_offset_l1: [i16; MAX_REF_IDX_ACTIVE],
	/// `delta_chroma_weight_l1[i][j]`, Cb then Cr.
	pub delta_chroma_weight_l1: [[i8; 2]; MAX_REF_IDX_ACTIVE],
	/// `delta_chroma_offset_l1[i][j]`, Cb then Cr.
	pub delta_chroma_offset_l1: [[i32; 2]; MAX_REF_IDX_ACTIVE],
}

/// The weights and offsets of one reference picture list.
struct ListWeights<'a> {
	luma_weight_flag: &'a mut [bool; MAX_REF_IDX_ACTIVE],
	chroma_weight_flag: &'a mut [bool; MAX_REF_IDX_ACTIVE],
	delta_luma_weight: &'a mut [i8; MAX_REF_IDX_ACTIVE],
	luma_offset: &'a mut [i16; MAX_REF_IDX_ACTIVE],
	delta_chroma_weight: &'a mut [[i8; 2]; MAX_REF_IDX_ACTIVE],
	delta_chroma_offset: &'a mut [[i32; 2]; MAX_REF_IDX_ACTIVE],
}

impl ListWeights<'_> {
	fn read(&mut self, r: &mut BitReader, active: usize, chroma: bool, pps: &Pps) -> Result<()> {
		let sps = &pps.sps;
		for flag in &mut self.luma_weight_flag[..active] {
			*flag = r.read_bit()?;
		}
		if chroma {
			for flag in &mut self.chroma_weight_flag[..active] {
				*flag = r.read_bit()?;
			}
		}
		// 7.4.7.3: offsets span WpOffsetHalfRange either way, and chroma deltas four times it.
		let half_y = sps.wp_offset_half_range_y as i32;
		let half_c = sps.wp_offset_half_range_c as i32;
		for i in 0..active {
			if self.luma_weight_flag[i] {
				self.delta_luma_weight[i] = r.read_se_bounded(-128, 127)?;
				self.luma_offset[i] = r.read_se_bounded(-half_y, half_y - 1)?;
			}
			if self.chroma_weight_flag[i] {
				for j in 0..2 {
					self.delta_chroma_weight[i][j] = r.read_se_bounded(-128, 127)?;
					self.delta_chroma_offset[i][j] = r.read_se_bounded(-4 * half_c, 4 * half_c - 1)?;
				}
			}
		}
		Ok(())
	}
}

/// A slice segment header (7.3.6.1), with the variables 7.4.7.1 derives from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SliceHeader {
	/// `first_slice_segment_in_pic_flag`.
	pub first_slice_segment_in_pic_flag: bool,
	/// `no_output_of_prior_pics_flag`.
	pub no_output_of_prior_pics_flag: bool,
	/// `slice_pic_parameter_set_id`.
	pub pic_parameter_set_id: u8,
	/// `dependent_slice_segment_flag`: the fields after `segment_address` are the previous
	/// independent segment's, which [`Slice::replace_header`] copies in.
	pub dependent_slice_segment_flag: bool,
	/// `slice_segment_address`.
	pub segment_address: u32,
	/// `slice_type`.
	pub type_: SliceType,
	/// `pic_output_flag`, inferred set when absent.
	pub pic_output_flag: bool,
	/// `colour_plane_id`.
	pub colour_plane_id: u8,
	/// `slice_pic_order_cnt_lsb`, 0 for an IDR picture.
	pub pic_order_cnt_lsb: u16,
	/// `short_term_ref_pic_set_sps_flag`.
	pub short_term_ref_pic_set_sps_flag: bool,
	/// The `st_ref_pic_set` the header carries itself, when it names none of the SPS's.
	pub short_term_ref_pic_set: ShortTermRefPicSet,
	/// `short_term_ref_pic_set_idx`.
	pub short_term_ref_pic_set_idx: u8,
	/// `num_long_term_sps`.
	pub num_long_term_sps: u8,
	/// `num_long_term_pics`.
	pub num_long_term_pics: u8,
	/// `lt_idx_sps[i]`.
	pub lt_idx_sps: [u8; MAX_PICS],
	/// `PocLsbLt[i]`.
	pub poc_lsb_lt: [u32; MAX_PICS],
	/// `UsedByCurrPicLt[i]`.
	pub used_by_curr_pic_lt: [bool; MAX_PICS],
	/// `delta_poc_msb_present_flag[i]`.
	pub delta_poc_msb_present_flag: [bool; MAX_PICS],
	/// `DeltaPocMsbCycleLt[i]` (7-52).
	pub delta_poc_msb_cycle_lt: [u32; MAX_PICS],
	/// `slice_temporal_mvp_enabled_flag`.
	pub temporal_mvp_enabled_flag: bool,
	/// `slice_sao_luma_flag`.
	pub sao_luma_flag: bool,
	/// `slice_sao_chroma_flag`.
	pub sao_chroma_flag: bool,
	/// `num_ref_idx_active_override_flag`.
	pub num_ref_idx_active_override_flag: bool,
	/// `num_ref_idx_l0_active_minus1`, signalled or the PPS's default.
	pub num_ref_idx_l0_active_minus1: u8,
	/// `num_ref_idx_l1_active_minus1`, signalled or the PPS's default.
	pub num_ref_idx_l1_active_minus1: u8,
	/// `ref_pic_lists_modification`.
	pub ref_pic_list_modification: RefPicListModification,
	/// `mvd_l1_zero_flag`.
	pub mvd_l1_zero_flag: bool,
	/// `cabac_init_flag`.
	pub cabac_init_flag: bool,
	/// `collocated_from_l0_flag`, inferred set when absent.
	pub collocated_from_l0_flag: bool,
	/// `collocated_ref_idx`.
	pub collocated_ref_idx: u8,
	/// `pred_weight_table`.
	pub pred_weight_table: PredWeightTable,
	/// `five_minus_max_num_merge_cand`.
	pub five_minus_max_num_merge_cand: u8,
	/// `use_integer_mv_flag`, inferred from `motion_vector_resolution_control_idc` when absent.
	pub use_integer_mv_flag: bool,
	/// `slice_qp_delta`.
	pub qp_delta: i8,
	/// `slice_cb_qp_offset`.
	pub cb_qp_offset: i8,
	/// `slice_cr_qp_offset`.
	pub cr_qp_offset: i8,
	/// `slice_act_y_qp_offset`.
	pub slice_act_y_qp_offset: i8,
	/// `slice_act_cb_qp_offset`.
	pub slice_act_cb_qp_offset: i8,
	/// `slice_act_cr_qp_offset`.
	pub slice_act_cr_qp_offset: i8,
	/// `cu_chroma_qp_offset_enabled_flag`.
	pub cu_chroma_qp_offset_enabled_flag: bool,
	/// `deblocking_filter_override_flag`.
	pub deblocking_filter_override_flag: bool,
	/// `slice_deblocking_filter_disabled_flag`, inferred from the PPS when absent.
	pub deblocking_filter_disabled_flag: bool,
	/// `slice_beta_offset_div2`, inferred from the PPS when absent.
	pub beta_offset_div2: i8,
	/// `slice_tc_offset_div2`, inferred from the PPS when absent.
	pub tc_offset_div2: i8,
	/// `slice_loop_filter_across_slices_enabled_flag`, inferred from the PPS when absent.
	pub loop_filter_across_slices_enabled_flag: bool,
	/// `num_entry_point_offsets`.
	pub num_entry_point_offsets: u32,
	/// `offset_len_minus1`.
	pub offset_len_minus1: u8,
	/// `entry_point_offset_minus1[i]`.
	pub entry_point_offset_minus1: Vec<u32>,
	/// `NumPicTotalCurr` (7-55).
	pub num_pic_total_curr: u32,
	/// The header's size in bits, NAL unit header included and emulation prevention excluded:
	/// slice data starts at byte `header_bit_size / 8` of the unescaped NAL unit.
	pub header_bit_size: u32,
	/// The emulation prevention bytes the header holds.
	pub n_emulation_prevention_bytes: u32,
	/// `CurrRpsIdx`: the SPS's set the picture uses, or `num_short_term_ref_pic_sets` for the
	/// header's own.
	pub curr_rps_idx: u8,
	/// The bits of the header's own `st_ref_pic_set`, emulation prevention excluded.
	pub st_rps_bits: u32,
}

impl SliceHeader {
	/// Reads a slice segment header from `nalu` against `pps`, through `byte_alignment()`.
	pub(crate) fn read(nalu: &Nalu, pps: &Pps, r: &mut BitReader) -> Result<Self> {
		let sps = &pps.sps;
		let nal_type = nalu.header.type_;
		let mut hdr = SliceHeader {
			first_slice_segment_in_pic_flag: r.read_bit()?,
			// Absent, both infer 1 (7.4.7.1).
			pic_output_flag: true,
			collocated_from_l0_flag: true,
			..Default::default()
		};
		if nal_type.is_irap() {
			hdr.no_output_of_prior_pics_flag = r.read_bit()?;
		}
		hdr.pic_parameter_set_id = pps.pic_parameter_set_id;
		// The PPS id, which the caller read to find `pps`.
		r.read_ue::<u32>()?;

		// The values an absent element infers (7.4.7.1).
		hdr.deblocking_filter_disabled_flag = pps.deblocking_filter_disabled_flag;
		hdr.beta_offset_div2 = pps.beta_offset_div2;
		hdr.tc_offset_div2 = pps.tc_offset_div2;
		hdr.loop_filter_across_slices_enabled_flag = pps.loop_filter_across_slices_enabled_flag;
		hdr.curr_rps_idx = sps.num_short_term_ref_pic_sets;
		hdr.use_integer_mv_flag = sps.scc_extension.motion_vector_resolution_control_idc != 0;

		if !hdr.first_slice_segment_in_pic_flag {
			if pps.dependent_slice_segments_enabled_flag {
				hdr.dependent_slice_segment_flag = r.read_bit()?;
			}
			hdr.segment_address = r.read_bits(ceil_log2(sps.pic_size_in_ctbs_y))?;
			// 7.4.7.1: the segment lies in the picture, after its first CTB.
			ensure(
				(1..sps.pic_size_in_ctbs_y).contains(&hdr.segment_address),
				"slice_segment_address",
			)?;
		}

		if !hdr.dependent_slice_segment_flag {
			hdr.read_independent(nalu, pps, r)?;
		}

		if pps.tiles_enabled_flag || pps.entropy_coding_sync_enabled_flag {
			let columns = u32::from(pps.num_tile_columns_minus1) + 1;
			let rows = u32::from(pps.num_tile_rows_minus1) + 1;
			// 7.4.7.1
			let max = match (pps.tiles_enabled_flag, pps.entropy_coding_sync_enabled_flag) {
				(false, _) => sps.pic_height_in_ctbs_y - 1,
				(true, false) => columns * rows - 1,
				(true, true) => columns * sps.pic_height_in_ctbs_y - 1,
			};
			hdr.num_entry_point_offsets = r.read_ue_max(max)?;
			if hdr.num_entry_point_offsets > 0 {
				hdr.offset_len_minus1 = r.read_ue_max(31)?;
				let bits = u32::from(hdr.offset_len_minus1) + 1;
				// Each offset reads at least a bit, so the input bounds the allocation.
				for _ in 0..hdr.num_entry_point_offsets {
					hdr.entry_point_offset_minus1.push(r.read_bits(bits)?);
				}
			}
		}

		if pps.slice_segment_header_extension_present_flag {
			let length = r.read_ue_max::<usize>(256)?;
			// slice_segment_header_extension_data_byte
			r.skip_bits(8 * length)?;
		}

		// byte_alignment(): a one bit, then zeros up to the byte.
		ensure(r.read_bit()?, "alignment_bit_equal_to_one")?;
		while !r.byte_aligned() {
			ensure(!r.read_bit()?, "alignment_bit_equal_to_zero")?;
		}

		// Aligned, the reader sits on the first byte of slice data.
		// Only a budget above 512 MiB lets a header outgrow the field.
		hdr.header_bit_size =
			u32::try_from(16 + r.position()).map_err(|_| Error::Invalid("slice_segment_header length"))?;
		hdr.n_emulation_prevention_bytes = epb_before(nalu.payload(), r.position() / 8) as u32;
		Ok(hdr)
	}

	/// The part of the header a dependent slice segment inherits.
	fn read_independent(&mut self, nalu: &Nalu, pps: &Pps, r: &mut BitReader) -> Result<()> {
		let sps = &pps.sps;
		let nal_type = nalu.header.type_;
		r.skip_bits(pps.num_extra_slice_header_bits.into())?;

		self.type_ = match r.read_ue_max::<u8>(2)? {
			0 => SliceType::B,
			1 => SliceType::P,
			_ => SliceType::I,
		};
		// 7.4.7.1: a base-layer IRAP picture predicts from nothing but, with screen content
		// coding, itself.
		ensure(
			!nal_type.is_irap()
				|| nalu.header.nuh_layer_id > 0
				|| pps.scc_extension.curr_pic_ref_enabled_flag
				|| self.type_.is_i(),
			"slice_type",
		)?;

		if pps.output_flag_present_flag {
			self.pic_output_flag = r.read_bit()?;
		}
		if sps.separate_colour_plane_flag {
			self.colour_plane_id = r.read_bits(2)?;
			ensure(self.colour_plane_id <= 2, "colour_plane_id")?;
		}

		// The pictures the reference picture set names, which 7.4.7.1 bounds to the DPB.
		let highest = usize::from(sps.max_sub_layers_minus1);
		let max_pics = sps.max_dec_pic_buffering_minus1[highest];
		if !nal_type.is_idr() {
			let bits = u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4;
			self.pic_order_cnt_lsb = r.read_bits(bits)?;
			self.short_term_ref_pic_set_sps_flag = r.read_bit()?;

			if !self.short_term_ref_pic_set_sps_flag {
				let bits_before = r.position();
				self.short_term_ref_pic_set = ShortTermRefPicSet::read(
					r,
					&sps.short_term_ref_pic_set,
					sps.num_short_term_ref_pic_sets,
					sps.num_short_term_ref_pic_sets,
					max_pics,
				)?;
				self.st_rps_bits = (r.position() - bits_before) as u32;
			} else {
				// 7.4.7.1: the SPS has a set to name.
				ensure(sps.num_short_term_ref_pic_sets > 0, "short_term_ref_pic_set_sps_flag")?;
				if sps.num_short_term_ref_pic_sets > 1 {
					let bits = ceil_log2(sps.num_short_term_ref_pic_sets.into());
					self.short_term_ref_pic_set_idx = r.read_bits(bits)?;
					ensure(
						self.short_term_ref_pic_set_idx < sps.num_short_term_ref_pic_sets,
						"short_term_ref_pic_set_idx",
					)?;
				}
				self.curr_rps_idx = self.short_term_ref_pic_set_idx;
			}

			if sps.long_term_ref_pics_present_flag {
				self.read_long_term(r, pps, max_pics)?;
			}

			if sps.temporal_mvp_enabled_flag {
				self.temporal_mvp_enabled_flag = r.read_bit()?;
			}
		}

		if sps.sample_adaptive_offset_enabled_flag {
			self.sao_luma_flag = r.read_bit()?;
			if sps.chroma_array_type != 0 {
				self.sao_chroma_flag = r.read_bit()?;
			}
		}

		if !self.type_.is_i() {
			self.read_inter(r, pps)?;
		}

		// 7.4.7.1: SliceQpY lies in -QpBdOffsetY..=51.
		let init_qp = 26 + i32::from(pps.init_qp_minus26);
		let qp_bd_offset_y = pps.qp_bd_offset_y as i32;
		self.qp_delta = r.read_se_bounded(-qp_bd_offset_y - init_qp, 51 - init_qp)?;

		if pps.slice_chroma_qp_offsets_present_flag {
			// 7.4.7.1: the PPS and slice offsets together also lie in -12..=12.
			let cb = i32::from(pps.cb_qp_offset);
			self.cb_qp_offset = r.read_se_bounded(-12 - cb.min(0), 12 - cb.max(0))?;
			let cr = i32::from(pps.cr_qp_offset);
			self.cr_qp_offset = r.read_se_bounded(-12 - cr.min(0), 12 - cr.max(0))?;
		}

		if pps.scc_extension.slice_act_qp_offsets_present_flag {
			self.slice_act_y_qp_offset = r.read_se_bounded(-12, 12)?;
			self.slice_act_cb_qp_offset = r.read_se_bounded(-12, 12)?;
			self.slice_act_cr_qp_offset = r.read_se_bounded(-12, 12)?;
		}

		if pps.range_extension.chroma_qp_offset_list_enabled_flag {
			self.cu_chroma_qp_offset_enabled_flag = r.read_bit()?;
		}

		if pps.deblocking_filter_override_enabled_flag {
			self.deblocking_filter_override_flag = r.read_bit()?;
		}
		if self.deblocking_filter_override_flag {
			self.deblocking_filter_disabled_flag = r.read_bit()?;
			if !self.deblocking_filter_disabled_flag {
				self.beta_offset_div2 = r.read_se_bounded(-6, 6)?;
				self.tc_offset_div2 = r.read_se_bounded(-6, 6)?;
			}
		}

		if pps.loop_filter_across_slices_enabled_flag
			&& (self.sao_luma_flag || self.sao_chroma_flag || !self.deblocking_filter_disabled_flag)
		{
			self.loop_filter_across_slices_enabled_flag = r.read_bit()?;
		}
		Ok(())
	}

	/// The long-term reference pictures, with `PocLsbLt`, `UsedByCurrPicLt` and
	/// `DeltaPocMsbCycleLt` (7-52).
	fn read_long_term(&mut self, r: &mut BitReader, pps: &Pps, max_pics: u8) -> Result<()> {
		let sps = &pps.sps;
		if sps.num_long_term_ref_pics_sps > 0 {
			self.num_long_term_sps = r.read_ue_max(sps.num_long_term_ref_pics_sps.into())?;
		}
		// 7.4.7.1: the short- and long-term pictures together fit the DPB.
		let st = match self.short_term_ref_pic_set_sps_flag {
			true => &sps.short_term_ref_pic_set[usize::from(self.curr_rps_idx)],
			false => &self.short_term_ref_pic_set,
		};
		let room = u32::from(max_pics).checked_sub(st.num_delta_pocs + u32::from(self.num_long_term_sps));
		let room = room.ok_or(Error::Invalid("num_long_term_sps"))?;
		self.num_long_term_pics = r.read_ue_max(room)?;

		let num_long_term_sps = usize::from(self.num_long_term_sps);
		let poc_bits = u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4;
		for i in 0..num_long_term_sps + usize::from(self.num_long_term_pics) {
			if i < num_long_term_sps {
				if sps.num_long_term_ref_pics_sps > 1 {
					self.lt_idx_sps[i] = r.read_bits(ceil_log2(sps.num_long_term_ref_pics_sps.into()))?;
					ensure(self.lt_idx_sps[i] < sps.num_long_term_ref_pics_sps, "lt_idx_sps")?;
				}
				let idx = usize::from(self.lt_idx_sps[i]);
				self.poc_lsb_lt[i] = sps.lt_ref_pic_poc_lsb_sps[idx];
				self.used_by_curr_pic_lt[i] = sps.used_by_curr_pic_lt_sps_flag[idx];
			} else {
				self.poc_lsb_lt[i] = r.read_bits(poc_bits)?;
				self.used_by_curr_pic_lt[i] = r.read_bit()?;
			}

			self.delta_poc_msb_present_flag[i] = r.read_bit()?;
			if self.delta_poc_msb_present_flag[i] {
				// 7.4.7.1: up to 2^(32 - log2_max_pic_order_cnt_lsb_minus4 - 4).
				self.delta_poc_msb_cycle_lt[i] = r.read_ue_max(1 << (32 - poc_bits))?;
			}
			// (7-52): each cycle after the first of its kind adds to the one before.
			if i != 0 && i != num_long_term_sps {
				self.delta_poc_msb_cycle_lt[i] = self.delta_poc_msb_cycle_lt[i]
					.checked_add(self.delta_poc_msb_cycle_lt[i - 1])
					.ok_or(Error::Invalid("delta_poc_msb_cycle_lt"))?;
			}
		}
		Ok(())
	}

	/// The fields of a P or B slice, from `num_ref_idx_active_override_flag` through
	/// `use_integer_mv_flag`.
	fn read_inter(&mut self, r: &mut BitReader, pps: &Pps) -> Result<()> {
		let sps = &pps.sps;
		self.num_ref_idx_active_override_flag = r.read_bit()?;
		if self.num_ref_idx_active_override_flag {
			self.num_ref_idx_l0_active_minus1 = r.read_ue_max(MAX_REF_IDX_ACTIVE as u32 - 1)?;
			if self.type_.is_b() {
				self.num_ref_idx_l1_active_minus1 = r.read_ue_max(MAX_REF_IDX_ACTIVE as u32 - 1)?;
			}
		} else {
			self.num_ref_idx_l0_active_minus1 = pps.num_ref_idx_l0_default_active_minus1;
			if self.type_.is_b() {
				self.num_ref_idx_l1_active_minus1 = pps.num_ref_idx_l1_default_active_minus1;
			}
		}

		// (7-55)
		let st = match self.short_term_ref_pic_set_sps_flag {
			true => &sps.short_term_ref_pic_set[usize::from(self.curr_rps_idx)],
			false => &self.short_term_ref_pic_set,
		};
		let used = |flags: &[bool]| flags.iter().filter(|&&used| used).count() as u32;
		self.num_pic_total_curr = used(&st.used_by_curr_pic_s0[..usize::from(st.num_negative_pics)])
			+ used(&st.used_by_curr_pic_s1[..usize::from(st.num_positive_pics)])
			+ used(&self.used_by_curr_pic_lt[..usize::from(self.num_long_term_sps + self.num_long_term_pics)])
			+ u32::from(pps.scc_extension.curr_pic_ref_enabled_flag);
		// 7.4.7.2: an inter slice has something to predict from.
		ensure(self.num_pic_total_curr > 0, "NumPicTotalCurr")?;

		if pps.lists_modification_present_flag && self.num_pic_total_curr > 1 {
			let bits = ceil_log2(self.num_pic_total_curr);
			let entries = |r: &mut BitReader, active_minus1: u8| -> Result<Vec<u32>> {
				(0..=active_minus1)
					.map(|_| {
						let entry = r.read_bits(bits)?;
						ensure(entry < self.num_pic_total_curr, "list_entry")?;
						Ok(entry)
					})
					.collect()
			};
			let rplm = &mut self.ref_pic_list_modification;
			rplm.ref_pic_list_modification_flag_l0 = r.read_bit()?;
			if rplm.ref_pic_list_modification_flag_l0 {
				rplm.list_entry_l0 = entries(r, self.num_ref_idx_l0_active_minus1)?;
			}
			if self.type_.is_b() {
				rplm.ref_pic_list_modification_flag_l1 = r.read_bit()?;
				if rplm.ref_pic_list_modification_flag_l1 {
					rplm.list_entry_l1 = entries(r, self.num_ref_idx_l1_active_minus1)?;
				}
			}
		}

		if self.type_.is_b() {
			self.mvd_l1_zero_flag = r.read_bit()?;
		}
		if pps.cabac_init_present_flag {
			self.cabac_init_flag = r.read_bit()?;
		}
		if self.temporal_mvp_enabled_flag {
			if self.type_.is_b() {
				self.collocated_from_l0_flag = r.read_bit()?;
			}
			let active_minus1 = match self.collocated_from_l0_flag {
				true => self.num_ref_idx_l0_active_minus1,
				false => self.num_ref_idx_l1_active_minus1,
			};
			if active_minus1 > 0 {
				self.collocated_ref_idx = r.read_ue_max(active_minus1.into())?;
			}
		}

		if (pps.weighted_pred_flag && self.type_.is_p()) || (pps.weighted_bipred_flag && self.type_.is_b()) {
			self.read_pred_weight_table(r, pps)?;
		}

		// 7.4.7.1: MaxNumMergeCand lies in 1..=5.
		self.five_minus_max_num_merge_cand = r.read_ue_max(4)?;
		if sps.scc_extension.motion_vector_resolution_control_idc == 2 {
			self.use_integer_mv_flag = r.read_bit()?;
		}
		Ok(())
	}

	/// `pred_weight_table` (7.3.6.3).
	fn read_pred_weight_table(&mut self, r: &mut BitReader, pps: &Pps) -> Result<()> {
		// The weights of a list entry that is the current picture itself are left out, which
		// takes the list's pictures to know.
		if pps.scc_extension.curr_pic_ref_enabled_flag {
			return Err(Error::Unsupported("weighted prediction from the current picture"));
		}
		let chroma = pps.sps.chroma_array_type != 0;
		let pwt = &mut self.pred_weight_table;
		pwt.luma_log2_weight_denom = r.read_ue_max(7)?;
		pwt.chroma_log2_weight_denom = pwt.luma_log2_weight_denom;
		if chroma {
			// 7.4.7.3: ChromaLog2WeightDenom lies in 0..=7.
			let luma = i32::from(pwt.luma_log2_weight_denom);
			pwt.delta_chroma_log2_weight_denom = r.read_se_bounded(-luma, 7 - luma)?;
			pwt.chroma_log2_weight_denom = (luma + i32::from(pwt.delta_chroma_log2_weight_denom)) as u8;
		}

		ListWeights {
			luma_weight_flag: &mut pwt.luma_weight_l0_flag,
			chroma_weight_flag: &mut pwt.chroma_weight_l0_flag,
			delta_luma_weight: &mut pwt.delta_luma_weight_l0,
			luma_offset: &mut pwt.luma_offset_l0,
			delta_chroma_weight: &mut pwt.delta_chroma_weight_l0,
			delta_chroma_offset: &mut pwt.delta_chroma_offset_l0,
		}
		.read(r, usize::from(self.num_ref_idx_l0_active_minus1) + 1, chroma, pps)?;
		if self.type_.is_b() {
			ListWeights {
				luma_weight_flag: &mut pwt.luma_weight_l1_flag,
				chroma_weight_flag: &mut pwt.chroma_weight_l1_flag,
				delta_luma_weight: &mut pwt.delta_luma_weight_l1,
				luma_offset: &mut pwt.luma_offset_l1,
				delta_chroma_weight: &mut pwt.delta_chroma_weight_l1,
				delta_chroma_offset: &mut pwt.delta_chroma_offset_l1,
			}
			.read(r, usize::from(self.num_ref_idx_l1_active_minus1) + 1, chroma, pps)?;
		}
		Ok(())
	}
}

/// A slice segment: its header and the NAL unit holding it.
#[derive(Clone, Debug)]
pub struct Slice<'a> {
	/// The slice segment header.
	pub header: SliceHeader,
	/// The NAL unit the segment came in.
	pub nalu: Nalu<'a>,
}

impl Slice<'_> {
	/// Fills a dependent slice segment's header with the fields it inherits from `header`, the
	/// independent segment before it (7.4.7.1).
	pub fn replace_header(&mut self, header: SliceHeader) -> Result<()> {
		if !self.header.dependent_slice_segment_flag {
			return Err(Error::Invalid("replacing an independent slice segment's header"));
		}
		let own = std::mem::replace(&mut self.header, header);
		let hdr = &mut self.header;
		hdr.first_slice_segment_in_pic_flag = own.first_slice_segment_in_pic_flag;
		hdr.no_output_of_prior_pics_flag = own.no_output_of_prior_pics_flag;
		hdr.pic_parameter_set_id = own.pic_parameter_set_id;
		hdr.dependent_slice_segment_flag = own.dependent_slice_segment_flag;
		hdr.segment_address = own.segment_address;
		hdr.num_entry_point_offsets = own.num_entry_point_offsets;
		hdr.offset_len_minus1 = own.offset_len_minus1;
		hdr.entry_point_offset_minus1 = own.entry_point_offset_minus1;
		hdr.header_bit_size = own.header_bit_size;
		hdr.n_emulation_prevention_bytes = own.n_emulation_prevention_bytes;
		Ok(())
	}
}
