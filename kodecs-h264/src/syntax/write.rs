//! Writes what the reader reads: SPS (7.3.2.1.1), PPS (7.3.2.2), and slice headers (7.3.3),
//! each as an Annex B NAL unit. The builders check what they build by reading it back, so they
//! only return what the parsers accept.

use super::bits::{Error, escape};
use super::nal::{NaluHeader, NaluType};
use super::pps::Pps;
use super::scaling::Matrix;
use super::slice::{Marking, Mmco, Modification, SliceHeader, SliceType, Weight, WeightTable};
use super::sps::{Crop, Hrd, Level, Limits, PicOrderCnt, Profile, Sps, Vui, chroma_format_present};

/// The start code every written NAL unit begins with.
const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Accumulates an RBSP, most significant bit first.
#[derive(Debug, Default, Clone)]
pub(crate) struct BitWriter {
	bytes: Vec<u8>,
	/// Bits used in the last byte, 0 when it is whole.
	used: u8,
}

impl BitWriter {
	pub(crate) fn bit(&mut self, bit: bool) {
		if self.used == 0 {
			self.bytes.push(0);
		}
		if bit {
			*self.bytes.last_mut().expect("pushed above") |= 0x80 >> self.used;
		}
		self.used = (self.used + 1) % 8;
	}

	/// Writes `u(n)`, refusing a value that needs more than `n` bits.
	pub(crate) fn bits(&mut self, n: u32, value: u32) -> Result<(), Error> {
		if n > 32 || u64::from(value) >> n != 0 {
			return Err(Error::Range);
		}
		for i in (0..n).rev() {
			self.bit((value >> i) & 1 == 1);
		}
		Ok(())
	}

	/// Writes `ue(v)` (9.1), up to the largest value the reader takes.
	pub(crate) fn ue(&mut self, value: u32) -> Result<(), Error> {
		if value == u32::MAX {
			return Err(Error::Range);
		}
		let code = value + 1;
		let len = 32 - code.leading_zeros();
		for _ in 1..len {
			self.bit(false);
		}
		self.bits(len, code)
	}

	/// Writes `ue(v)` of `value - offset`, the `_minus1` and `_minus4` form.
	fn ue_minus(&mut self, value: u32, offset: u32) -> Result<(), Error> {
		self.ue(value.checked_sub(offset).ok_or(Error::Range)?)
	}

	/// Writes `se(v)` (9.1.1).
	pub(crate) fn se(&mut self, value: i32) -> Result<(), Error> {
		let code = match value {
			i32::MIN => return Err(Error::Range),
			v if v > 0 => 2 * v.unsigned_abs() - 1,
			v => 2 * v.unsigned_abs(),
		};
		self.ue(code)
	}

	/// The bits written.
	#[cfg(feature = "encode")]
	pub(crate) fn len(&self) -> usize {
		8 * self.bytes.len() - usize::from((8 - self.used) % 8)
	}

	/// Whether the next bit starts a byte.
	#[cfg(feature = "encode")]
	pub(crate) fn byte_aligned(&self) -> bool {
		self.used == 0
	}

	/// Appends every bit `other` holds.
	#[cfg(feature = "encode")]
	pub(crate) fn append(&mut self, other: &BitWriter) {
		if self.used == 0 {
			self.bytes.extend_from_slice(&other.bytes);
			self.used = other.used;
			return;
		}
		let whole = other.bytes.len() - usize::from(other.used != 0);
		for &byte in &other.bytes[..whole] {
			self.byte(byte);
		}
		if other.used != 0 {
			let last = other.bytes[whole];
			for i in 0..other.used {
				self.bit(last & (0x80 >> i) != 0);
			}
		}
	}

	/// Writes 8 bits.
	#[cfg(feature = "encode")]
	pub(crate) fn byte(&mut self, value: u8) {
		if self.used == 0 {
			self.bytes.push(value);
		} else {
			*self.bytes.last_mut().expect("a partial byte") |= value >> self.used;
			self.bytes.push(value << (8 - self.used));
		}
	}

	/// Empties the writer.
	#[cfg(feature = "encode")]
	pub(crate) fn clear(&mut self) {
		self.bytes.clear();
		self.used = 0;
	}

	/// Writes `rbsp_trailing_bits()` (7.3.2.11).
	pub(crate) fn trailing(mut self) -> Vec<u8> {
		self.bit(true);
		while self.used != 0 {
			self.bit(false);
		}
		self.bytes
	}
}

/// Appends a start code, the NAL header byte, and the escaped RBSP.
pub(crate) fn nal(header: NaluHeader, rbsp: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
	let unit_type = header.type_.value();
	if header.ref_idc > 3 || unit_type > 31 {
		return Err(Error::Range);
	}
	out.extend_from_slice(&START_CODE);
	out.push(header.ref_idc << 5 | unit_type);
	escape(rbsp, out);
	Ok(())
}

/// The header of a parameter set, which must be a reference (7.4.1).
fn parameter_set(ref_idc: u8, type_: NaluType) -> Result<NaluHeader, Error> {
	match ref_idc {
		1..=3 => Ok(NaluHeader { ref_idc, type_ }),
		_ => Err(Error::Range),
	}
}

/// Writes the scaling lists, each explicitly: the 4x4 ones, then the 8x8 ones with `lists_8x8`,
/// which an SPS always signals and a PPS with `transform_8x8_mode_flag`.
fn scaling(w: &mut BitWriter, matrix: &Matrix, lists_8x8: bool) -> Result<(), Error> {
	if matrix.lists_4x4.len() != 96 || (matrix.lists_8x8.len() != 128 && matrix.lists_8x8.len() != 384) {
		return Err(Error::Range);
	}
	let count = if lists_8x8 { 6 + matrix.lists_8x8.len() / 64 } else { 6 };
	let lists = matrix.lists_4x4.chunks(16).chain(matrix.lists_8x8.chunks(64));
	for list in lists.take(count) {
		w.bit(true);
		let mut last: i32 = 8;
		for &value in list {
			// A zero would end the list early (7.4.2.1.1.1).
			if value == 0 {
				return Err(Error::Range);
			}
			// delta_scale wraps modulo 256 into -128..=127.
			let delta = (i32::from(value) - last + 128).rem_euclid(256) - 128;
			w.se(delta)?;
			last = i32::from(value);
		}
	}
	Ok(())
}

fn hrd(w: &mut BitWriter, hrd: &Hrd) -> Result<(), Error> {
	w.ue_minus(hrd.cpbs.len() as u32, 1)?;
	w.bits(4, hrd.bit_rate_scale.into())?;
	w.bits(4, hrd.cpb_size_scale.into())?;
	for cpb in &hrd.cpbs {
		w.ue(cpb.bit_rate_value_minus1)?;
		w.ue(cpb.cpb_size_value_minus1)?;
		w.bit(cpb.cbr);
	}
	w.bits(5, hrd.initial_cpb_removal_delay_length_minus1.into())?;
	w.bits(5, hrd.cpb_removal_delay_length_minus1.into())?;
	w.bits(5, hrd.dpb_output_delay_length_minus1.into())?;
	w.bits(5, hrd.time_offset_length.into())
}

/// Writes `flag` and, when there is one, `value` with `f`.
fn optional<T>(
	w: &mut BitWriter,
	value: Option<&T>,
	f: impl FnOnce(&mut BitWriter, &T) -> Result<(), Error>,
) -> Result<(), Error> {
	w.bit(value.is_some());
	match value {
		Some(value) => f(w, value),
		None => Ok(()),
	}
}

fn vui(w: &mut BitWriter, vui: &Vui) -> Result<(), Error> {
	optional(w, vui.aspect_ratio.as_ref(), |w, a| {
		w.bits(8, a.idc.into())?;
		if a.idc == 255 {
			w.bits(16, a.sar_width.into())?;
			w.bits(16, a.sar_height.into())?;
		}
		Ok(())
	})?;
	optional(w, vui.overscan_appropriate.as_ref(), |w, &o| {
		w.bit(o);
		Ok(())
	})?;
	optional(w, vui.video_signal.as_ref(), |w, s| {
		w.bits(3, s.video_format.into())?;
		w.bit(s.full_range);
		optional(w, s.colour.as_ref(), |w, c| {
			w.bits(8, c.primaries.into())?;
			w.bits(8, c.transfer.into())?;
			w.bits(8, c.matrix.into())
		})
	})?;
	optional(w, vui.chroma_loc.as_ref(), |w, loc| {
		w.ue(loc[0].into())?;
		w.ue(loc[1].into())
	})?;
	optional(w, vui.timing.as_ref(), |w, t| {
		w.bits(32, t.num_units_in_tick)?;
		w.bits(32, t.time_scale)?;
		w.bit(t.fixed_frame_rate);
		Ok(())
	})?;
	optional(w, vui.nal_hrd.as_ref(), hrd)?;
	optional(w, vui.vcl_hrd.as_ref(), hrd)?;
	if vui.nal_hrd.is_some() || vui.vcl_hrd.is_some() {
		w.bit(vui.low_delay_hrd);
	}
	w.bit(vui.pic_struct_present);
	optional(w, vui.restriction.as_ref(), |w, r| {
		w.bit(r.motion_vectors_over_pic_boundaries);
		w.ue(r.max_bytes_per_pic_denom.into())?;
		w.ue(r.max_bits_per_mb_denom.into())?;
		w.ue(r.log2_max_mv_length_horizontal.into())?;
		w.ue(r.log2_max_mv_length_vertical.into())?;
		w.ue(r.max_num_reorder_frames.into())?;
		w.ue(r.max_dec_frame_buffering.into())
	})
}

/// One crop offset in crop units of `unit` luma samples (7.4.2.1.1).
fn crop_units(samples: u32, unit: u32) -> Result<u32, Error> {
	match samples % unit {
		0 => Ok(samples / unit),
		_ => Err(Error::Range),
	}
}

fn sps_rbsp(sps: &Sps) -> Result<Vec<u8>, Error> {
	let mut w = BitWriter::default();
	w.bits(8, sps.profile.value().into())?;
	w.bits(8, sps.constraint_flags.into())?;
	w.bits(8, sps.level.value().into())?;
	w.ue(sps.id.into())?;
	// The syntax follows the value written, even from a hand-built `Unknown`.
	if chroma_format_present(Profile::new(sps.profile.value())) {
		let chroma_444 = sps.chroma_format_idc == 3;
		if sps.separate_colour_plane && !chroma_444 {
			return Err(Error::Range);
		}
		if let Some(m) = &sps.scaling
			&& m.lists_8x8.len() != if chroma_444 { 384 } else { 128 }
		{
			return Err(Error::Range);
		}
		w.ue(sps.chroma_format_idc.into())?;
		if chroma_444 {
			w.bit(sps.separate_colour_plane);
		}
		w.ue_minus(sps.bit_depth_luma.into(), 8)?;
		w.ue_minus(sps.bit_depth_chroma.into(), 8)?;
		w.bit(sps.transform_bypass);
		optional(&mut w, sps.scaling.as_ref(), |w, m| scaling(w, m, true))?;
	} else if sps.scaling.is_some()
		|| sps.chroma_format_idc != 1
		|| sps.separate_colour_plane
		|| sps.bit_depth_luma != 8
		|| sps.bit_depth_chroma != 8
		|| sps.transform_bypass
	{
		// The profile implies 8-bit 4:2:0 with flat scaling.
		return Err(Error::Range);
	}
	w.ue_minus(sps.log2_max_frame_num.into(), 4)?;
	match &sps.pic_order_cnt {
		PicOrderCnt::Lsb { log2_max_lsb } => {
			w.ue(0)?;
			w.ue_minus((*log2_max_lsb).into(), 4)?;
		}
		PicOrderCnt::Cycle {
			delta_always_zero,
			offset_for_non_ref_pic,
			offset_for_top_to_bottom_field,
			offset_for_ref_frame,
		} => {
			w.ue(1)?;
			w.bit(*delta_always_zero);
			w.se(*offset_for_non_ref_pic)?;
			w.se(*offset_for_top_to_bottom_field)?;
			w.ue(u32::try_from(offset_for_ref_frame.len()).map_err(|_| Error::Range)?)?;
			for &offset in offset_for_ref_frame {
				w.se(offset)?;
			}
		}
		PicOrderCnt::Decode => w.ue(2)?,
	}
	w.ue(sps.max_num_ref_frames.into())?;
	w.bit(sps.gaps_in_frame_num_allowed);
	w.ue_minus(sps.width_mbs, 1)?;
	// Field-capable sequences count heights in macroblock pairs.
	let map_unit_height = if sps.frame_mbs_only { 1 } else { 2 };
	if !sps.height_mbs.is_multiple_of(map_unit_height) || (sps.frame_mbs_only && sps.mb_adaptive_frame_field) {
		return Err(Error::Range);
	}
	w.ue_minus(sps.height_mbs / map_unit_height, 1)?;
	w.bit(sps.frame_mbs_only);
	if !sps.frame_mbs_only {
		w.bit(sps.mb_adaptive_frame_field);
	}
	w.bit(sps.direct_8x8_inference);
	// Crop units are one chroma sample wide and one map unit high (7.4.2.1.1).
	let (unit_x, unit_y) = match sps.chroma_array_type() {
		1 => (2, 2 * map_unit_height),
		2 => (2, map_unit_height),
		_ => (1, map_unit_height),
	};
	optional(&mut w, sps.crop.as_ref(), |w, c: &Crop| {
		for (offset, unit) in [(c.left, unit_x), (c.right, unit_x), (c.top, unit_y), (c.bottom, unit_y)] {
			w.ue(crop_units(offset, unit)?)?;
		}
		Ok(())
	})?;
	optional(&mut w, sps.vui.as_ref(), vui)?;
	Ok(w.trailing())
}

impl Sps {
	/// Appends this SPS as an Annex B NAL unit with a nonzero `nal_ref_idc`.
	pub fn write(&self, ref_idc: u8, out: &mut Vec<u8>) -> Result<(), Error> {
		nal(parameter_set(ref_idc, NaluType::Sps)?, &sps_rbsp(self)?, out)
	}
}

fn pps_rbsp(pps: &Pps) -> Result<Vec<u8>, Error> {
	let mut w = BitWriter::default();
	w.ue(pps.id.into())?;
	w.ue(pps.sps_id.into())?;
	w.bit(pps.entropy_coding_mode);
	w.bit(pps.bottom_field_pic_order_in_frame_present);
	// num_slice_groups_minus1: one slice group.
	w.ue(0)?;
	w.ue_minus(pps.num_ref_idx_l0_default_active.into(), 1)?;
	w.ue_minus(pps.num_ref_idx_l1_default_active.into(), 1)?;
	w.bit(pps.weighted_pred);
	w.bits(2, pps.weighted_bipred_idc.into())?;
	w.se(pps.pic_init_qp.checked_sub(26).ok_or(Error::Range)?)?;
	w.se(pps.pic_init_qs.checked_sub(26).ok_or(Error::Range)?)?;
	w.se(pps.chroma_qp_index_offset)?;
	w.bit(pps.deblocking_filter_control_present);
	w.bit(pps.constrained_intra_pred);
	w.bit(pps.redundant_pic_cnt_present);
	// The High profile tail, written only when it differs from what its absence implies.
	if pps.transform_8x8_mode
		|| pps.scaling.is_some()
		|| pps.second_chroma_qp_index_offset != pps.chroma_qp_index_offset
	{
		w.bit(pps.transform_8x8_mode);
		optional(&mut w, pps.scaling.as_ref(), |w, m| {
			scaling(w, m, pps.transform_8x8_mode)
		})?;
		w.se(pps.second_chroma_qp_index_offset)?;
	}
	Ok(w.trailing())
}

impl Pps {
	/// Appends this PPS as an Annex B NAL unit with a nonzero `nal_ref_idc`.
	pub fn write(&self, ref_idc: u8, out: &mut Vec<u8>) -> Result<(), Error> {
		nal(parameter_set(ref_idc, NaluType::Pps)?, &pps_rbsp(self)?, out)
	}
}

/// Writes one list's `ref_pic_list_modification_flag_lX` and its operations (7.3.3.1).
fn modifications(w: &mut BitWriter, ops: Option<&Vec<Modification>>) -> Result<(), Error> {
	optional(w, ops, |w, ops| {
		for op in ops {
			if op.idc > 2 {
				return Err(Error::Range);
			}
			w.ue(op.idc.into())?;
			w.ue(op.value)?;
		}
		w.ue(3)
	})
}

/// Writes one reference's weights, flagging each component only when it differs from the
/// default it would be inferred as (7.4.3.2). Without `chroma`, the chroma weights must be
/// their defaults, since the syntax has none.
fn weight(w: &mut BitWriter, weight: &Weight, table: &WeightTable, chroma: bool) -> Result<(), Error> {
	let luma = weight.luma_weight != 1 << table.luma_log2_denom || weight.luma_offset != 0;
	w.bit(luma);
	if luma {
		w.se(weight.luma_weight)?;
		w.se(weight.luma_offset)?;
	}
	let chroma_default = 1 << table.chroma_log2_denom;
	let explicit = weight.chroma_weight != [chroma_default; 2] || weight.chroma_offset != [0; 2];
	match (chroma, explicit) {
		(true, _) => w.bit(explicit),
		(false, false) => {}
		(false, true) => return Err(Error::Range),
	}
	if explicit {
		for c in 0..2 {
			w.se(weight.chroma_weight[c])?;
			w.se(weight.chroma_offset[c])?;
		}
	}
	Ok(())
}

/// Writes `pred_weight_table()` (7.3.3.2): one weight per active reference of each list, with
/// chroma weights when `chroma`.
fn weight_table(w: &mut BitWriter, table: &WeightTable, header: &SliceHeader, chroma: bool) -> Result<(), Error> {
	if table.luma_log2_denom > 7
		|| table.chroma_log2_denom > 7
		|| (!chroma && table.chroma_log2_denom != 0)
		|| table.l0.len() != usize::from(header.num_ref_idx_l0_active)
		|| table.l1.len() != usize::from(header.num_ref_idx_l1_active)
	{
		return Err(Error::Range);
	}
	w.ue(table.luma_log2_denom.into())?;
	if chroma {
		w.ue(table.chroma_log2_denom.into())?;
	}
	for entry in table.l0.iter().chain(&table.l1) {
		weight(w, entry, table, chroma)?;
	}
	Ok(())
}

/// Writes `dec_ref_pic_marking()` (7.3.3.3).
fn marking(w: &mut BitWriter, marking: &Marking, idr: bool) -> Result<(), Error> {
	match (marking, idr) {
		(Marking::Idr(no_output_of_prior_pics, long_term), true) => {
			w.bit(*no_output_of_prior_pics);
			w.bit(*long_term);
		}
		(Marking::Sliding, false) => w.bit(false),
		(Marking::Adaptive(ops), false) => {
			w.bit(true);
			for op in ops {
				match *op {
					Mmco::ForgetShort(difference) => {
						w.ue(1)?;
						w.ue(difference)?;
					}
					Mmco::ForgetLong(pic_num) => {
						w.ue(2)?;
						w.ue(pic_num)?;
					}
					Mmco::ShortToLong(difference, idx) => {
						w.ue(3)?;
						w.ue(difference)?;
						w.ue(idx)?;
					}
					Mmco::MaxLong(max) => {
						w.ue(4)?;
						w.ue(max)?;
					}
					Mmco::ForgetAll => w.ue(5)?,
					Mmco::CurrentToLong(idx) => {
						w.ue(6)?;
						w.ue(idx)?;
					}
				}
			}
			w.ue(0)?;
		}
		_ => return Err(Error::Range),
	}
	Ok(())
}

/// Writes a slice header's syntax, returning it unpadded.
pub(crate) fn slice_bits(header: &SliceHeader, nal: NaluHeader, sps: &Sps, pps: &Pps) -> Result<BitWriter, Error> {
	let idr = match NaluType::new(nal.type_.value()) {
		NaluType::Slice | NaluType::SliceDpa => false,
		NaluType::SliceIdr => true,
		_ => return Err(Error::Unsupported),
	};
	if header.pps_id != pps.id || pps.sps_id != sps.id || header.slice_type_raw % 5 != header.slice_type as u8 {
		return Err(Error::Range);
	}
	let (p, b) = (header.slice_type.inter(), header.slice_type == SliceType::B);
	let switching = matches!(header.slice_type, SliceType::Sp | SliceType::Si);
	let mut w = BitWriter::default();
	w.ue(header.first_mb_in_slice)?;
	w.ue(header.slice_type_raw.into())?;
	w.ue(header.pps_id.into())?;
	match (sps.separate_colour_plane, header.colour_plane_id) {
		(true, id) => w.bits(2, id.into())?,
		(false, 0) => {}
		_ => return Err(Error::Range),
	}
	w.bits(sps.log2_max_frame_num.into(), header.frame_num)?;
	match (sps.frame_mbs_only, header.field_pic, header.bottom_field) {
		(true, false, false) => {}
		(false, field, bottom) if field || !bottom => {
			w.bit(field);
			if field {
				w.bit(bottom);
			}
		}
		_ => return Err(Error::Range),
	}
	match (idr, header.idr_pic_id) {
		(true, Some(id)) => w.ue(id)?,
		(false, None) => {}
		_ => return Err(Error::Range),
	}
	let bottom_present = pps.bottom_field_pic_order_in_frame_present && !header.field_pic;
	match &sps.pic_order_cnt {
		PicOrderCnt::Lsb { log2_max_lsb } => {
			w.bits((*log2_max_lsb).into(), header.pic_order_cnt_lsb)?;
			if bottom_present {
				w.se(header.delta_pic_order_cnt_bottom)?;
			}
		}
		PicOrderCnt::Cycle {
			delta_always_zero: false,
			..
		} => {
			w.se(header.delta_pic_order_cnt[0])?;
			if bottom_present {
				w.se(header.delta_pic_order_cnt[1])?;
			}
		}
		PicOrderCnt::Cycle { .. } | PicOrderCnt::Decode => {}
	}
	if pps.redundant_pic_cnt_present {
		w.ue(header.redundant_pic_cnt.into())?;
	}
	if b {
		w.bit(header.direct_spatial_mv_pred);
	}
	if p {
		let l1_default = if b { pps.num_ref_idx_l1_default_active } else { 0 };
		let differs = header.num_ref_idx_l0_active != pps.num_ref_idx_l0_default_active
			|| header.num_ref_idx_l1_active != l1_default;
		w.bit(differs);
		if differs {
			w.ue_minus(header.num_ref_idx_l0_active.into(), 1)?;
			if b {
				w.ue_minus(header.num_ref_idx_l1_active.into(), 1)?;
			}
		}
		modifications(&mut w, header.modification_l0.as_ref())?;
	}
	if b {
		modifications(&mut w, header.modification_l1.as_ref())?;
	}
	let weighted = (pps.weighted_pred && matches!(header.slice_type, SliceType::P | SliceType::Sp))
		|| (pps.weighted_bipred_idc == 1 && header.slice_type == SliceType::B);
	match (weighted, &header.weights) {
		(true, Some(table)) => weight_table(&mut w, table, header, sps.chroma_array_type() != 0)?,
		(false, None) => {}
		_ => return Err(Error::Range),
	}
	match (nal.ref_idc, &header.marking) {
		(0, None) => {}
		(1..=3, Some(m)) => marking(&mut w, m, idr)?,
		_ => return Err(Error::Range),
	}
	if pps.entropy_coding_mode && p {
		w.ue(header.cabac_init_idc.into())?;
	}
	w.se(header.slice_qp.checked_sub(pps.pic_init_qp).ok_or(Error::Range)?)?;
	match (header.slice_type, header.sp_for_switch) {
		(SliceType::Sp, sp_for_switch) => w.bit(sp_for_switch),
		(_, false) => {}
		_ => return Err(Error::Range),
	}
	match (switching, header.slice_qs) {
		(true, qs) => w.se(qs.checked_sub(pps.pic_init_qs).ok_or(Error::Range)?)?,
		(false, 0) => {}
		_ => return Err(Error::Range),
	}
	if pps.deblocking_filter_control_present {
		w.ue(header.disable_deblocking_filter_idc.into())?;
		if header.disable_deblocking_filter_idc != 1 {
			w.se(header.slice_alpha_c0_offset_div2)?;
			w.se(header.slice_beta_offset_div2)?;
		}
	}
	Ok(w)
}

impl SliceHeader {
	/// Appends this header as the start of an Annex B NAL unit, zero padded to a whole byte,
	/// and returns the number of padding bits. Slice data starts at the first of those bits, or
	/// at the next byte when there are none. A header ending in zero bytes gets no trailing
	/// emulation prevention byte, since the slice data after it decides whether one is needed.
	/// In data partition A, `slice_id` comes first, at that same point.
	pub fn write(&self, nal: NaluHeader, sps: &Sps, pps: &Pps, out: &mut Vec<u8>) -> Result<u8, Error> {
		let w = slice_bits(self, nal, sps, pps)?;
		let padding = (8 - w.used) % 8;
		self::nal(nal, &w.bytes, out)?;
		if w.bytes.ends_with(&[0, 0]) && out.ends_with(&[0, 0, 3]) {
			out.pop();
		}
		Ok(padding)
	}
}

/// Builds an SPS for progressive 8-bit 4:2:0 frames.
#[derive(Debug, Clone)]
pub struct SpsBuilder {
	sps: Sps,
	width: u32,
	height: u32,
}

impl SpsBuilder {
	/// An SPS with id 0, 4-bit `frame_num` and POC LSBs, one reference frame, direct 8x8
	/// inference, and no VUI.
	pub fn new(profile: Profile, level: Level) -> Self {
		Self {
			sps: Sps {
				profile,
				constraint_flags: 0,
				level,
				limits: Limits {
					max_fs: 0,
					max_dpb_mbs: 0,
					max_nal_bytes: 0,
				},
				id: 0,
				chroma_format_idc: 1,
				separate_colour_plane: false,
				bit_depth_luma: 8,
				bit_depth_chroma: 8,
				transform_bypass: false,
				scaling: None,
				log2_max_frame_num: 4,
				pic_order_cnt: PicOrderCnt::Lsb { log2_max_lsb: 4 },
				max_num_ref_frames: 1,
				gaps_in_frame_num_allowed: false,
				width_mbs: 0,
				height_mbs: 0,
				frame_mbs_only: true,
				mb_adaptive_frame_field: false,
				direct_8x8_inference: true,
				crop: None,
				vui: None,
				max_dpb_frames: 0,
			},
			width: 0,
			height: 0,
		}
	}

	/// `constraint_set0_flag` to `constraint_set5_flag` in bits 7 to 2.
	pub fn constraint_flags(mut self, flags: u8) -> Self {
		self.sps.constraint_flags = flags;
		self
	}

	/// `seq_parameter_set_id`, up to 31.
	pub fn id(mut self, id: u8) -> Self {
		self.sps.id = id;
		self
	}

	/// The picture size in luma samples, which must be set. An odd size is refused, since
	/// 4:2:0 crops in pairs of samples.
	pub fn resolution(mut self, width: u32, height: u32) -> Self {
		self.width = width;
		self.height = height;
		self
	}

	/// `log2_max_frame_num_minus4 + 4`, in 4..=16.
	pub fn log2_max_frame_num(mut self, log2: u8) -> Self {
		self.sps.log2_max_frame_num = log2;
		self
	}

	/// `pic_order_cnt_type` and what it brings.
	pub fn pic_order_cnt(mut self, poc: PicOrderCnt) -> Self {
		self.sps.pic_order_cnt = poc;
		self
	}

	/// `max_num_ref_frames`.
	pub fn max_num_ref_frames(mut self, frames: u8) -> Self {
		self.sps.max_num_ref_frames = frames;
		self
	}

	/// `direct_8x8_inference_flag`.
	pub fn direct_8x8_inference(mut self, direct: bool) -> Self {
		self.sps.direct_8x8_inference = direct;
		self
	}

	/// `vui_parameters`.
	pub fn vui(mut self, vui: Vui) -> Self {
		self.sps.vui = Some(vui);
		self
	}

	/// The SPS, as the parser reads it back, or the error it reports.
	pub fn build(mut self) -> Result<Sps, Error> {
		let mbs = |samples: u32| samples.div_ceil(16);
		self.sps.width_mbs = mbs(self.width);
		self.sps.height_mbs = mbs(self.height);
		// The samples the last macroblock overshoots, without computing 16 times the count.
		let right = (16 - self.width % 16) % 16;
		let bottom = (16 - self.height % 16) % 16;
		self.sps.crop = (right != 0 || bottom != 0).then_some(Crop {
			left: 0,
			right,
			top: 0,
			bottom,
		});
		Sps::from_rbsp(&sps_rbsp(&self.sps)?)
	}
}

/// Builds a PPS against its SPS, with one slice group.
#[derive(Debug, Clone)]
pub struct PpsBuilder<'a> {
	sps: &'a Sps,
	pps: Pps,
}

impl<'a> PpsBuilder<'a> {
	/// A CAVLC PPS with id 0, one default reference per list, and `pic_init_qp` 26.
	pub fn new(sps: &'a Sps) -> Self {
		Self {
			sps,
			pps: Pps {
				id: 0,
				sps_id: sps.id,
				entropy_coding_mode: false,
				bottom_field_pic_order_in_frame_present: false,
				num_ref_idx_l0_default_active: 1,
				num_ref_idx_l1_default_active: 1,
				weighted_pred: false,
				weighted_bipred_idc: 0,
				pic_init_qp: 26,
				pic_init_qs: 26,
				chroma_qp_index_offset: 0,
				deblocking_filter_control_present: false,
				constrained_intra_pred: false,
				redundant_pic_cnt_present: false,
				transform_8x8_mode: false,
				scaling: None,
				second_chroma_qp_index_offset: 0,
			},
		}
	}

	/// `pic_parameter_set_id`.
	pub fn id(mut self, id: u8) -> Self {
		self.pps.id = id;
		self
	}

	/// `entropy_coding_mode_flag`: CABAC rather than CAVLC.
	pub fn entropy_coding_mode(mut self, cabac: bool) -> Self {
		self.pps.entropy_coding_mode = cabac;
		self
	}

	/// `num_ref_idx_l0_default_active_minus1 + 1`, in 1..=32.
	pub fn num_ref_idx_l0_default_active(mut self, count: u8) -> Self {
		self.pps.num_ref_idx_l0_default_active = count;
		self
	}

	/// `pic_init_qp_minus26 + 26`, in `-QpBdOffsetY..=51`.
	pub fn pic_init_qp(mut self, qp: i32) -> Self {
		self.pps.pic_init_qp = qp;
		self
	}

	/// `deblocking_filter_control_present_flag`.
	pub fn deblocking_filter_control_present(mut self, present: bool) -> Self {
		self.pps.deblocking_filter_control_present = present;
		self
	}

	/// `transform_8x8_mode_flag`.
	pub fn transform_8x8_mode(mut self, enabled: bool) -> Self {
		self.pps.transform_8x8_mode = enabled;
		self
	}

	/// The PPS, as the parser reads it back against its SPS, or the error it reports.
	pub fn build(self) -> Result<Pps, Error> {
		Pps::parse(&pps_rbsp(&self.pps)?, self.sps)
	}
}

/// Builds a slice header against its SPS and PPS.
#[derive(Debug, Clone)]
pub struct SliceHeaderBuilder<'a> {
	sps: &'a Sps,
	pps: &'a Pps,
	header: SliceHeader,
}

impl<'a> SliceHeaderBuilder<'a> {
	/// A header for the slice starting the picture, with the PPS's default reference counts,
	/// its `pic_init_qp`, and sliding window or IDR reference marking.
	pub fn new(sps: &'a Sps, pps: &'a Pps, slice_type: SliceType) -> Self {
		let (l0, l1) = match slice_type {
			SliceType::I | SliceType::Si => (0, 0),
			SliceType::P | SliceType::Sp => (pps.num_ref_idx_l0_default_active, 0),
			SliceType::B => (pps.num_ref_idx_l0_default_active, pps.num_ref_idx_l1_default_active),
		};
		Self {
			sps,
			pps,
			header: SliceHeader {
				header_bit_size: 0,
				first_mb_in_slice: 0,
				slice_type_raw: slice_type as u8,
				slice_type,
				pps_id: pps.id,
				colour_plane_id: 0,
				frame_num: 0,
				field_pic: false,
				bottom_field: false,
				idr_pic_id: None,
				pic_order_cnt_lsb: 0,
				delta_pic_order_cnt_bottom: 0,
				delta_pic_order_cnt: [0, 0],
				redundant_pic_cnt: 0,
				direct_spatial_mv_pred: false,
				num_ref_idx_l0_active: l0,
				num_ref_idx_l1_active: l1,
				modification_l0: None,
				modification_l1: None,
				weights: None,
				marking: None,
				cabac_init_idc: 0,
				slice_qp: pps.pic_init_qp,
				sp_for_switch: false,
				slice_qs: 0,
				disable_deblocking_filter_idc: 0,
				slice_alpha_c0_offset_div2: 0,
				slice_beta_offset_div2: 0,
			},
		}
	}

	/// `first_mb_in_slice`.
	pub fn first_mb_in_slice(mut self, mb: u32) -> Self {
		self.header.first_mb_in_slice = mb;
		self
	}

	/// `frame_num`, below `MaxFrameNum`.
	pub fn frame_num(mut self, frame_num: u32) -> Self {
		self.header.frame_num = frame_num;
		self
	}

	/// `pic_order_cnt_lsb`, below `MaxPicOrderCntLsb`.
	pub fn pic_order_cnt_lsb(mut self, lsb: u32) -> Self {
		self.header.pic_order_cnt_lsb = lsb;
		self
	}

	/// `SliceQPY`, the PPS's `pic_init_qp` by default.
	pub fn slice_qp(mut self, qp: i32) -> Self {
		self.header.slice_qp = qp;
		self
	}

	/// `idr_pic_id`, which IDR pictures require and others refuse.
	pub fn idr_pic_id(mut self, id: u32) -> Self {
		self.header.idr_pic_id = Some(id);
		self
	}

	/// The header of a slice in the NAL unit `nal`, as the parser reads it back, or the error
	/// it reports.
	pub fn build(mut self, nal: NaluHeader) -> Result<SliceHeader, Error> {
		if self.header.marking.is_none() && nal.ref_idc != 0 {
			self.header.marking = Some(match nal.type_ {
				NaluType::SliceIdr => Marking::Idr(false, false),
				_ => Marking::Sliding,
			});
		}
		let mut w = slice_bits(&self.header, nal, self.sps, self.pps)?;
		// The parser requires slice data after the header: one set bit stands in for it.
		w.bit(true);
		SliceHeader::parse(&w.trailing(), nal, self.sps, self.pps)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::syntax::bits::BitReader;

	#[test]
	fn exp_golomb_round_trips() {
		let unsigned = [0, 1, 2, 3, 7, 8, 255, 65535, u32::MAX - 1];
		let signed = [0, 1, -1, 2, -2, 127, -128, i32::MAX, i32::MIN + 1];
		let mut w = BitWriter::default();
		for v in unsigned {
			w.ue(v).unwrap();
		}
		for v in signed {
			w.se(v).unwrap();
		}
		let bytes = w.trailing();
		let mut r = BitReader::rbsp(&bytes, false).unwrap();
		for v in unsigned {
			assert_eq!(r.read_ue(), Ok(v));
		}
		for v in signed {
			assert_eq!(r.read_se(), Ok(v));
		}
		assert!(!r.more_data());
	}

	#[test]
	fn refuses_what_the_reader_cannot_read() {
		let mut w = BitWriter::default();
		assert_eq!(w.ue(u32::MAX), Err(Error::Range));
		assert_eq!(w.se(i32::MIN), Err(Error::Range));
		assert_eq!(w.bits(3, 8), Err(Error::Range));
		assert_eq!(w.bits(32, u32::MAX), Ok(()));
	}

	/// The encoder's usual stream: an IDR and a P slice of a cropped 1080p Main profile SPS.
	#[test]
	fn builds_parameter_sets_and_slices() {
		let sps = SpsBuilder::new(Profile::Main, Level::L4)
			.resolution(1920, 1080)
			.log2_max_frame_num(8)
			.pic_order_cnt(PicOrderCnt::Lsb { log2_max_lsb: 9 })
			.build()
			.unwrap();
		assert_eq!((sps.width_mbs, sps.height_mbs), (120, 68));
		assert_eq!(sps.crop.map(|c| c.bottom), Some(8));
		let pps = PpsBuilder::new(&sps)
			.entropy_coding_mode(true)
			.deblocking_filter_control_present(true)
			.build()
			.unwrap();
		let idr = NaluHeader {
			ref_idc: 3,
			type_: NaluType::SliceIdr,
		};
		let header = SliceHeaderBuilder::new(&sps, &pps, SliceType::I)
			.idr_pic_id(1)
			.build(idr)
			.unwrap();
		assert_eq!(header.marking, Some(Marking::Idr(false, false)));
		let p = NaluHeader {
			ref_idc: 1,
			type_: NaluType::Slice,
		};
		let header = SliceHeaderBuilder::new(&sps, &pps, SliceType::P)
			.frame_num(1)
			.pic_order_cnt_lsb(2)
			.build(p)
			.unwrap();

		let mut out = Vec::new();
		let padding = header.write(p, &sps, &pps, &mut out).unwrap();
		assert_eq!(&out[..5], &[0, 0, 0, 1, 0x21]);
		// The header's own bits, without the NAL header byte, end `padding` bits before the end.
		assert_eq!((out.len() - 4) * 8 - usize::from(padding), header.header_bit_size);
	}

	/// An `Unknown` holding a named value writes the syntax of that variant.
	#[test]
	fn unknown_holding_a_named_value() {
		let sps = SpsBuilder::new(Profile::High, Level::L4)
			.resolution(64, 64)
			.build()
			.unwrap();
		let mut hand = sps.clone();
		hand.profile = Profile::Unknown(100);
		hand.level = Level::Unknown(40);
		let mut out = Vec::new();
		hand.write(3, &mut out).unwrap();
		assert_eq!(Sps::parse(&out[4..], 1 << 20), Ok(sps.clone()));
		assert_eq!(Limits::new(hand.profile, false, hand.level), Ok(sps.limits));
	}

	#[test]
	fn builders_refuse_invalid_values() {
		// Without a resolution.
		assert_eq!(SpsBuilder::new(Profile::Main, Level::L4).build(), Err(Error::Range));
		assert_eq!(
			SpsBuilder::new(Profile::Main, Level::L4).resolution(641, 480).build(),
			Err(Error::Range)
		);
		// The parser takes a level Table A-1 lacks under level 6.2's limits, which a decoder refuses.
		let unknown = SpsBuilder::new(Profile::Main, Level::Unknown(7))
			.resolution(640, 480)
			.build()
			.unwrap();
		assert_eq!(unknown.limits, Limits::new(Profile::Main, false, Level::L6_2).unwrap());
		assert_eq!(unknown.check_decoder_scope(), Err(Error::Range));
		// Sizes whose macroblock count times 16 overflows, and QPs whose offsets do.
		let huge = SpsBuilder::new(Profile::Main, Level::L4).resolution(u32::MAX - 1, 1080);
		assert!(huge.build().is_err());
		let sps = SpsBuilder::new(Profile::Baseline, Level::L3)
			.resolution(640, 480)
			.build()
			.unwrap();
		assert_eq!(PpsBuilder::new(&sps).pic_init_qp(52).build(), Err(Error::Range));
		assert_eq!(PpsBuilder::new(&sps).pic_init_qp(i32::MIN).build(), Err(Error::Range));
		let pps = PpsBuilder::new(&sps).build().unwrap();
		// An IDR without its idr_pic_id.
		let idr = NaluHeader {
			ref_idc: 3,
			type_: NaluType::SliceIdr,
		};
		assert_eq!(
			SliceHeaderBuilder::new(&sps, &pps, SliceType::I).build(idr),
			Err(Error::Range)
		);
		// frame_num past MaxFrameNum.
		let p = NaluHeader {
			ref_idc: 1,
			type_: NaluType::Slice,
		};
		let header = SliceHeaderBuilder::new(&sps, &pps, SliceType::P).frame_num(16);
		assert_eq!(header.build(p), Err(Error::Range));
	}
}
