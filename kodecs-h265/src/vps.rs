use crate::bits::{BitReader, ensure, finish_with_extension_data, rbsp};
use crate::hrd::Hrd;
use crate::ptl::{MAX_SUB_LAYERS, ProfileTierLevel};
use crate::rps::MAX_PICS;
use crate::{Error, Nalu, NaluType, Result};

/// A video parameter set (7.3.2.1), its base-layer part; `vps_extension` is skipped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vps {
	/// `vps_video_parameter_set_id`.
	pub video_parameter_set_id: u8,
	/// `vps_base_layer_internal_flag`.
	pub base_layer_internal_flag: bool,
	/// `vps_base_layer_available_flag`.
	pub base_layer_available_flag: bool,
	/// `vps_max_layers_minus1`.
	pub max_layers_minus1: u8,
	/// `vps_max_sub_layers_minus1`.
	pub max_sub_layers_minus1: u8,
	/// `vps_temporal_id_nesting_flag`.
	pub temporal_id_nesting_flag: bool,
	/// `profile_tier_level`.
	pub profile_tier_level: ProfileTierLevel,
	/// `vps_sub_layer_ordering_info_present_flag`.
	pub sub_layer_ordering_info_present_flag: bool,
	/// `vps_max_dec_pic_buffering_minus1[i]` of each sub-layer, inferred for those not signalled.
	pub max_dec_pic_buffering_minus1: [u8; MAX_SUB_LAYERS],
	/// `vps_max_num_reorder_pics[i]` of each sub-layer, inferred for those not signalled.
	pub max_num_reorder_pics: [u8; MAX_SUB_LAYERS],
	/// `vps_max_latency_increase_plus1[i]` of each sub-layer, inferred for those not signalled.
	pub max_latency_increase_plus1: [u32; MAX_SUB_LAYERS],
	/// `vps_max_layer_id`.
	pub max_layer_id: u8,
	/// `vps_num_layer_sets_minus1`.
	pub num_layer_sets_minus1: u16,
	/// `vps_timing_info_present_flag`.
	pub timing_info_present_flag: bool,
	/// `vps_num_units_in_tick`, never 0 when present.
	pub num_units_in_tick: u32,
	/// `vps_time_scale`, never 0 when present.
	pub time_scale: u32,
	/// `vps_poc_proportional_to_timing_flag`.
	pub poc_proportional_to_timing_flag: bool,
	/// `vps_num_ticks_poc_diff_one_minus1`.
	pub num_ticks_poc_diff_one_minus1: u32,
	/// `hrd_layer_set_idx[i]` of each `hrd_parameters`.
	pub hrd_layer_set_idx: Vec<u16>,
	/// `cprms_present_flag[i]` of each `hrd_parameters`, set for the first.
	pub cprms_present_flag: Vec<bool>,
	/// The `hrd_parameters` structures, `vps_num_hrd_parameters` of them.
	pub hrd_parameters: Vec<Hrd>,
	/// `vps_extension_flag`: an extension, which is skipped, follows when set.
	pub extension_flag: bool,
}

impl Vps {
	/// Parses a VPS NAL unit, `nal` opening with its two header bytes, refusing one longer than
	/// `max_bytes` with [`Error::Budget`].
	pub fn parse(nal: &[u8], max_bytes: usize) -> Result<Self> {
		let nalu = Nalu::new(nal, max_bytes)?;
		if nalu.header.type_ != NaluType::Vps {
			return Err(Error::NalType(nalu.header.type_));
		}
		// 7.4.2.2: a VPS belongs to the base layer and sub-layer 0.
		ensure(nalu.header.nuh_layer_id == 0, "nuh_layer_id")?;
		ensure(nalu.header.nuh_temporal_id() == 0, "nuh_temporal_id_plus1")?;

		let rbsp = rbsp(nalu.payload(), max_bytes)?;
		let mut r = BitReader::new(&rbsp);
		let mut vps = Vps {
			video_parameter_set_id: r.read_bits(4)?,
			base_layer_internal_flag: r.read_bit()?,
			base_layer_available_flag: r.read_bit()?,
			max_layers_minus1: r.read_bits(6)?,
			max_sub_layers_minus1: r.read_bits(3)?,
			temporal_id_nesting_flag: r.read_bit()?,
			..Default::default()
		};
		ensure(
			usize::from(vps.max_sub_layers_minus1) < MAX_SUB_LAYERS,
			"vps_max_sub_layers_minus1",
		)?;
		// 7.4.3.1: a single sub-layer is nested.
		ensure(
			vps.max_sub_layers_minus1 > 0 || vps.temporal_id_nesting_flag,
			"vps_temporal_id_nesting_flag",
		)?;
		// vps_reserved_0xffff_16bits, which decoders ignore.
		r.skip_bits(16)?;
		vps.profile_tier_level = ProfileTierLevel::read(&mut r, vps.max_sub_layers_minus1)?;

		vps.sub_layer_ordering_info_present_flag = r.read_bit()?;
		(
			vps.max_dec_pic_buffering_minus1,
			vps.max_num_reorder_pics,
			vps.max_latency_increase_plus1,
		) = read_sub_layer_ordering(
			&mut r,
			vps.max_sub_layers_minus1,
			vps.sub_layer_ordering_info_present_flag,
			["vps_max_dec_pic_buffering_minus1", "vps_max_num_reorder_pics"],
		)?;

		vps.max_layer_id = r.read_bits(6)?;
		ensure(vps.max_layer_id < 63, "vps_max_layer_id")?;
		vps.num_layer_sets_minus1 = r.read_ue_max(1023)?;
		// layer_id_included_flag[i][j]
		r.skip_bits(usize::from(vps.num_layer_sets_minus1) * (usize::from(vps.max_layer_id) + 1))?;

		vps.timing_info_present_flag = r.read_bit()?;
		if vps.timing_info_present_flag {
			// 7.4.3.1 requires both above zero.
			vps.num_units_in_tick = r.read_bits(32)?;
			ensure(vps.num_units_in_tick > 0, "vps_num_units_in_tick")?;
			vps.time_scale = r.read_bits(32)?;
			ensure(vps.time_scale > 0, "vps_time_scale")?;
			vps.poc_proportional_to_timing_flag = r.read_bit()?;
			if vps.poc_proportional_to_timing_flag {
				vps.num_ticks_poc_diff_one_minus1 = r.read_ue_max(u32::MAX - 1)?;
			}

			let num_hrd_parameters: u16 = r.read_ue_max(u32::from(vps.num_layer_sets_minus1) + 1)?;
			// 7.4.3.1: an HRD for layer set 0 only when the base layer is internal.
			let min_layer_set = u32::from(!vps.base_layer_internal_flag);
			for i in 0..num_hrd_parameters {
				vps.hrd_layer_set_idx
					.push(r.read_ue_bounded(min_layer_set, vps.num_layer_sets_minus1.into())?);
				let cprms_present_flag = i == 0 || r.read_bit()?;
				vps.cprms_present_flag.push(cprms_present_flag);
				let common = match cprms_present_flag {
					true => None,
					false => vps.hrd_parameters.last(),
				};
				let hrd = Hrd::read(&mut r, common, vps.max_sub_layers_minus1, true)?;
				vps.hrd_parameters.push(hrd);
			}
		}

		vps.extension_flag = r.read_bit()?;
		match vps.extension_flag {
			true => finish_with_extension_data(r)?,
			false => r.finish()?,
		}
		Ok(vps)
	}
}

/// Each sub-layer's `max_dec_pic_buffering_minus1`, `max_num_reorder_pics`, and
/// `max_latency_increase_plus1`, as a VPS or SPS signals them (7.3.2.1, 7.3.2.2), the highest
/// sub-layer's applying to every one when `present` is unset. `names` are the first two
/// fields' syntax names, for errors.
pub(crate) fn read_sub_layer_ordering(
	r: &mut BitReader,
	max_sub_layers_minus1: u8,
	present: bool,
	names: [&'static str; 2],
) -> Result<([u8; MAX_SUB_LAYERS], [u8; MAX_SUB_LAYERS], [u32; MAX_SUB_LAYERS])> {
	let (mut dpb, mut reorder, mut latency) = ([0; MAX_SUB_LAYERS], [0; MAX_SUB_LAYERS], [0; MAX_SUB_LAYERS]);
	let highest = usize::from(max_sub_layers_minus1);
	let first = if present { 0 } else { highest };
	for i in first..=highest {
		// A.4.2: MaxDpbSize is at most 16.
		dpb[i] = r.read_ue_max(MAX_PICS as u32 - 1)?;
		reorder[i] = r.read_ue_max(dpb[i].into())?;
		latency[i] = r.read_ue_max(u32::MAX - 1)?;
		// 7.4.3.1, 7.4.3.2.1: no sub-layer needs less than the one below it.
		if i > first {
			ensure(dpb[i] >= dpb[i - 1], names[0])?;
			ensure(reorder[i] >= reorder[i - 1], names[1])?;
		}
	}
	for i in 0..first {
		(dpb[i], reorder[i], latency[i]) = (dpb[highest], reorder[highest], latency[highest]);
	}
	Ok((dpb, reorder, latency))
}
