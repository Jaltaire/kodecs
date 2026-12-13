use crate::bits::{BitReader, ensure, finish_with_extension_data, rbsp, rbsp_prefix, ue_max};
use crate::hrd::Hrd;
use crate::ptl::{Level, MAX_SUB_LAYERS, ProfileTierLevel};
use crate::rps::{MAX_PICS, ShortTermRefPicSet};
use crate::scaling::ScalingLists;
use crate::vps::read_sub_layer_ordering;
use crate::{Error, Nalu, NaluType, Result};

/// The most candidate long-term reference pictures an SPS lists (7.4.3.2.1).
pub(crate) const MAX_LONG_TERM_REF_PICS_SPS: usize = 32;

/// The largest picture dimension any level allows: `Sqrt(MaxLumaPs * 8)` at Level 6.2 (A.4.1).
const MAX_DIMENSION: u32 = 16888;

/// A point in a picture.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Point<T> {
	/// `x`.
	pub x: T,
	/// `y`.
	pub y: T,
}

/// A rectangle in a picture, from `min` to `max`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rect<T> {
	/// The top-left corner, inside the rectangle.
	pub min: Point<T>,
	/// The bottom-right corner, just outside it: `max - min` is the size.
	pub max: Point<T>,
}

/// `vui_parameters` (E.2.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vui {
	/// `aspect_ratio_info_present_flag`.
	pub aspect_ratio_info_present_flag: bool,
	/// `aspect_ratio_idc`: a row of Table E.1, or 255 for `sar_width` and `sar_height`.
	pub aspect_ratio_idc: u8,
	/// `sar_width`.
	pub sar_width: u16,
	/// `sar_height`.
	pub sar_height: u16,
	/// `overscan_info_present_flag`.
	pub overscan_info_present_flag: bool,
	/// `overscan_appropriate_flag`.
	pub overscan_appropriate_flag: bool,
	/// `video_signal_type_present_flag`.
	pub video_signal_type_present_flag: bool,
	/// `video_format`, 5 (unspecified) when absent.
	pub video_format: u8,
	/// `video_full_range_flag`.
	pub video_full_range_flag: bool,
	/// `colour_description_present_flag`.
	pub colour_description_present_flag: bool,
	/// `colour_primaries`, 2 (unspecified) when absent.
	pub colour_primaries: u8,
	/// `transfer_characteristics`, 2 (unspecified) when absent.
	pub transfer_characteristics: u8,
	/// `matrix_coeffs`, 2 (unspecified) when absent.
	pub matrix_coeffs: u8,
	/// `chroma_loc_info_present_flag`.
	pub chroma_loc_info_present_flag: bool,
	/// `chroma_sample_loc_type_top_field`.
	pub chroma_sample_loc_type_top_field: u8,
	/// `chroma_sample_loc_type_bottom_field`.
	pub chroma_sample_loc_type_bottom_field: u8,
	/// `neutral_chroma_indication_flag`.
	pub neutral_chroma_indication_flag: bool,
	/// `field_seq_flag`: the pictures are fields.
	pub field_seq_flag: bool,
	/// `frame_field_info_present_flag`.
	pub frame_field_info_present_flag: bool,
	/// `default_display_window_flag`.
	pub default_display_window_flag: bool,
	/// `def_disp_win_left_offset`.
	pub def_disp_win_left_offset: u32,
	/// `def_disp_win_right_offset`.
	pub def_disp_win_right_offset: u32,
	/// `def_disp_win_top_offset`.
	pub def_disp_win_top_offset: u32,
	/// `def_disp_win_bottom_offset`.
	pub def_disp_win_bottom_offset: u32,
	/// `vui_timing_info_present_flag`.
	pub timing_info_present_flag: bool,
	/// `vui_num_units_in_tick`, never 0 when present.
	pub num_units_in_tick: u32,
	/// `vui_time_scale`, never 0 when present.
	pub time_scale: u32,
	/// `vui_poc_proportional_to_timing_flag`.
	pub poc_proportional_to_timing_flag: bool,
	/// `vui_num_ticks_poc_diff_one_minus1`.
	pub num_ticks_poc_diff_one_minus1: u32,
	/// `vui_hrd_parameters_present_flag`.
	pub hrd_parameters_present_flag: bool,
	/// `hrd_parameters`.
	pub hrd: Hrd,
	/// `bitstream_restriction_flag`.
	pub bitstream_restriction_flag: bool,
	/// `tiles_fixed_structure_flag`.
	pub tiles_fixed_structure_flag: bool,
	/// `motion_vectors_over_pic_boundaries_flag`, inferred set when absent.
	pub motion_vectors_over_pic_boundaries_flag: bool,
	/// `restricted_ref_pic_lists_flag`.
	pub restricted_ref_pic_lists_flag: bool,
	/// `min_spatial_segmentation_idc`.
	pub min_spatial_segmentation_idc: u16,
	/// `max_bytes_per_pic_denom`, inferred 2 when absent.
	pub max_bytes_per_pic_denom: u8,
	/// `max_bits_per_min_cu_denom`, inferred 1 when absent.
	pub max_bits_per_min_cu_denom: u8,
	/// `log2_max_mv_length_horizontal`, inferred 15 when absent.
	pub log2_max_mv_length_horizontal: u8,
	/// `log2_max_mv_length_vertical`, inferred 15 when absent.
	pub log2_max_mv_length_vertical: u8,
}

impl Default for Vui {
	/// The values E.3.1 infers for an absent VUI.
	fn default() -> Self {
		Self {
			aspect_ratio_info_present_flag: false,
			aspect_ratio_idc: 0,
			sar_width: 0,
			sar_height: 0,
			overscan_info_present_flag: false,
			overscan_appropriate_flag: false,
			video_signal_type_present_flag: false,
			video_format: 5,
			video_full_range_flag: false,
			colour_description_present_flag: false,
			colour_primaries: 2,
			transfer_characteristics: 2,
			matrix_coeffs: 2,
			chroma_loc_info_present_flag: false,
			chroma_sample_loc_type_top_field: 0,
			chroma_sample_loc_type_bottom_field: 0,
			neutral_chroma_indication_flag: false,
			field_seq_flag: false,
			frame_field_info_present_flag: false,
			default_display_window_flag: false,
			def_disp_win_left_offset: 0,
			def_disp_win_right_offset: 0,
			def_disp_win_top_offset: 0,
			def_disp_win_bottom_offset: 0,
			timing_info_present_flag: false,
			num_units_in_tick: 0,
			time_scale: 0,
			poc_proportional_to_timing_flag: false,
			num_ticks_poc_diff_one_minus1: 0,
			hrd_parameters_present_flag: false,
			hrd: Hrd::default(),
			bitstream_restriction_flag: false,
			tiles_fixed_structure_flag: false,
			motion_vectors_over_pic_boundaries_flag: true,
			restricted_ref_pic_lists_flag: false,
			min_spatial_segmentation_idc: 0,
			max_bytes_per_pic_denom: 2,
			max_bits_per_min_cu_denom: 1,
			log2_max_mv_length_horizontal: 15,
			log2_max_mv_length_vertical: 15,
		}
	}
}

impl Vui {
	/// Reads `vui_parameters`, refusing values outside the specification's ranges when `check`
	/// is set; otherwise only the bounds that size the syntax apply.
	fn read(r: &mut BitReader, max_sub_layers_minus1: u8, check: bool) -> Result<Self> {
		let mut vui = Vui {
			aspect_ratio_info_present_flag: r.read_bit()?,
			..Default::default()
		};
		if vui.aspect_ratio_info_present_flag {
			vui.aspect_ratio_idc = r.read_bits(8)?;
			// EXTENDED_SAR
			if vui.aspect_ratio_idc == 255 {
				vui.sar_width = r.read_bits(16)?;
				vui.sar_height = r.read_bits(16)?;
			}
		}

		vui.overscan_info_present_flag = r.read_bit()?;
		if vui.overscan_info_present_flag {
			vui.overscan_appropriate_flag = r.read_bit()?;
		}

		vui.video_signal_type_present_flag = r.read_bit()?;
		if vui.video_signal_type_present_flag {
			vui.video_format = r.read_bits(3)?;
			vui.video_full_range_flag = r.read_bit()?;
			vui.colour_description_present_flag = r.read_bit()?;
			if vui.colour_description_present_flag {
				vui.colour_primaries = r.read_bits(8)?;
				vui.transfer_characteristics = r.read_bits(8)?;
				vui.matrix_coeffs = r.read_bits(8)?;
			}
		}

		vui.chroma_loc_info_present_flag = r.read_bit()?;
		if vui.chroma_loc_info_present_flag {
			vui.chroma_sample_loc_type_top_field = ue_max(r, 5, check)?;
			vui.chroma_sample_loc_type_bottom_field = ue_max(r, 5, check)?;
		}

		vui.neutral_chroma_indication_flag = r.read_bit()?;
		vui.field_seq_flag = r.read_bit()?;
		vui.frame_field_info_present_flag = r.read_bit()?;
		vui.default_display_window_flag = r.read_bit()?;
		if vui.default_display_window_flag {
			vui.def_disp_win_left_offset = r.read_ue()?;
			vui.def_disp_win_right_offset = r.read_ue()?;
			vui.def_disp_win_top_offset = r.read_ue()?;
			vui.def_disp_win_bottom_offset = r.read_ue()?;
		}

		vui.timing_info_present_flag = r.read_bit()?;
		if vui.timing_info_present_flag {
			// E.3.1 requires both above zero.
			vui.num_units_in_tick = r.read_bits(32)?;
			ensure(!check || vui.num_units_in_tick > 0, "vui_num_units_in_tick")?;
			vui.time_scale = r.read_bits(32)?;
			ensure(!check || vui.time_scale > 0, "vui_time_scale")?;

			vui.poc_proportional_to_timing_flag = r.read_bit()?;
			if vui.poc_proportional_to_timing_flag {
				vui.num_ticks_poc_diff_one_minus1 = ue_max(r, u32::MAX - 1, check)?;
			}

			vui.hrd_parameters_present_flag = r.read_bit()?;
			if vui.hrd_parameters_present_flag {
				vui.hrd = Hrd::read(r, None, max_sub_layers_minus1, check)?;
			}
		}

		vui.bitstream_restriction_flag = r.read_bit()?;
		if vui.bitstream_restriction_flag {
			vui.tiles_fixed_structure_flag = r.read_bit()?;
			vui.motion_vectors_over_pic_boundaries_flag = r.read_bit()?;
			vui.restricted_ref_pic_lists_flag = r.read_bit()?;
			vui.min_spatial_segmentation_idc = ue_max(r, 4095, check)?;
			vui.max_bytes_per_pic_denom = ue_max(r, 16, check)?;
			vui.max_bits_per_min_cu_denom = ue_max(r, 16, check)?;
			vui.log2_max_mv_length_horizontal = ue_max(r, 16, check)?;
			vui.log2_max_mv_length_vertical = ue_max(r, 15, check)?;
		}

		Ok(vui)
	}
}

/// `sps_range_extension` (7.3.2.2.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpsRangeExtension {
	/// `transform_skip_rotation_enabled_flag`.
	pub transform_skip_rotation_enabled_flag: bool,
	/// `transform_skip_context_enabled_flag`.
	pub transform_skip_context_enabled_flag: bool,
	/// `implicit_rdpcm_enabled_flag`.
	pub implicit_rdpcm_enabled_flag: bool,
	/// `explicit_rdpcm_enabled_flag`.
	pub explicit_rdpcm_enabled_flag: bool,
	/// `extended_precision_processing_flag`.
	pub extended_precision_processing_flag: bool,
	/// `intra_smoothing_disabled_flag`.
	pub intra_smoothing_disabled_flag: bool,
	/// `high_precision_offsets_enabled_flag`.
	pub high_precision_offsets_enabled_flag: bool,
	/// `persistent_rice_adaptation_enabled_flag`.
	pub persistent_rice_adaptation_enabled_flag: bool,
	/// `cabac_bypass_alignment_enabled_flag`.
	pub cabac_bypass_alignment_enabled_flag: bool,
}

/// `sps_scc_extension` (7.3.2.2.3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpsSccExtension {
	/// `sps_curr_pic_ref_enabled_flag`.
	pub curr_pic_ref_enabled_flag: bool,
	/// `palette_mode_enabled_flag`.
	pub palette_mode_enabled_flag: bool,
	/// `palette_max_size`.
	pub palette_max_size: u8,
	/// `delta_palette_max_predictor_size`.
	pub delta_palette_max_predictor_size: u8,
	/// `sps_palette_predictor_initializers_present_flag`.
	pub palette_predictor_initializers_present_flag: bool,
	/// `sps_num_palette_predictor_initializers_minus1`.
	pub num_palette_predictor_initializers_minus1: u8,
	/// `sps_palette_predictor_initializer[comp][i]`, one list per colour component coded.
	pub palette_predictor_initializer: [Vec<u16>; 3],
	/// `motion_vector_resolution_control_idc`.
	pub motion_vector_resolution_control_idc: u8,
	/// `intra_boundary_filtering_disabled_flag`.
	pub intra_boundary_filtering_disabled_flag: bool,
}

/// A sequence parameter set (7.3.2.2.1), with the variables 7.4.3.2.1 derives from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sps {
	/// `sps_video_parameter_set_id`.
	pub video_parameter_set_id: u8,
	/// `sps_max_sub_layers_minus1`.
	pub max_sub_layers_minus1: u8,
	/// `sps_temporal_id_nesting_flag`.
	pub temporal_id_nesting_flag: bool,
	/// `profile_tier_level`.
	pub profile_tier_level: ProfileTierLevel,
	/// `sps_seq_parameter_set_id`.
	pub seq_parameter_set_id: u8,
	/// `chroma_format_idc`.
	pub chroma_format_idc: u8,
	/// `separate_colour_plane_flag`.
	pub separate_colour_plane_flag: bool,
	/// `pic_width_in_luma_samples`.
	pub pic_width_in_luma_samples: u16,
	/// `pic_height_in_luma_samples`.
	pub pic_height_in_luma_samples: u16,
	/// `conformance_window_flag`.
	pub conformance_window_flag: bool,
	/// `conf_win_left_offset`, in chroma samples.
	pub conf_win_left_offset: u32,
	/// `conf_win_right_offset`, in chroma samples.
	pub conf_win_right_offset: u32,
	/// `conf_win_top_offset`, in chroma samples.
	pub conf_win_top_offset: u32,
	/// `conf_win_bottom_offset`, in chroma samples.
	pub conf_win_bottom_offset: u32,
	/// `bit_depth_luma_minus8`.
	pub bit_depth_luma_minus8: u8,
	/// `bit_depth_chroma_minus8`.
	pub bit_depth_chroma_minus8: u8,
	/// `log2_max_pic_order_cnt_lsb_minus4`.
	pub log2_max_pic_order_cnt_lsb_minus4: u8,
	/// `sps_sub_layer_ordering_info_present_flag`.
	pub sub_layer_ordering_info_present_flag: bool,
	/// `sps_max_dec_pic_buffering_minus1[i]` of each sub-layer, inferred for those not signalled.
	pub max_dec_pic_buffering_minus1: [u8; MAX_SUB_LAYERS],
	/// `sps_max_num_reorder_pics[i]` of each sub-layer, inferred for those not signalled.
	pub max_num_reorder_pics: [u8; MAX_SUB_LAYERS],
	/// `sps_max_latency_increase_plus1[i]` of each sub-layer, inferred for those not signalled.
	pub max_latency_increase_plus1: [u32; MAX_SUB_LAYERS],
	/// `log2_min_luma_coding_block_size_minus3`.
	pub log2_min_luma_coding_block_size_minus3: u8,
	/// `log2_diff_max_min_luma_coding_block_size`.
	pub log2_diff_max_min_luma_coding_block_size: u8,
	/// `log2_min_luma_transform_block_size_minus2`.
	pub log2_min_luma_transform_block_size_minus2: u8,
	/// `log2_diff_max_min_luma_transform_block_size`.
	pub log2_diff_max_min_luma_transform_block_size: u8,
	/// `max_transform_hierarchy_depth_inter`.
	pub max_transform_hierarchy_depth_inter: u8,
	/// `max_transform_hierarchy_depth_intra`.
	pub max_transform_hierarchy_depth_intra: u8,
	/// `scaling_list_enabled_flag`.
	pub scaling_list_enabled_flag: bool,
	/// `sps_scaling_list_data_present_flag`.
	pub scaling_list_data_present_flag: bool,
	/// The scaling lists signalled, or the defaults when enabled but not signalled.
	pub scaling_list: ScalingLists,
	/// `amp_enabled_flag`.
	pub amp_enabled_flag: bool,
	/// `sample_adaptive_offset_enabled_flag`.
	pub sample_adaptive_offset_enabled_flag: bool,
	/// `pcm_enabled_flag`.
	pub pcm_enabled_flag: bool,
	/// `pcm_sample_bit_depth_luma_minus1`.
	pub pcm_sample_bit_depth_luma_minus1: u8,
	/// `pcm_sample_bit_depth_chroma_minus1`.
	pub pcm_sample_bit_depth_chroma_minus1: u8,
	/// `log2_min_pcm_luma_coding_block_size_minus3`.
	pub log2_min_pcm_luma_coding_block_size_minus3: u8,
	/// `log2_diff_max_min_pcm_luma_coding_block_size`.
	pub log2_diff_max_min_pcm_luma_coding_block_size: u8,
	/// `pcm_loop_filter_disabled_flag`.
	pub pcm_loop_filter_disabled_flag: bool,
	/// `num_short_term_ref_pic_sets`.
	pub num_short_term_ref_pic_sets: u8,
	/// The `st_ref_pic_set` structures, one per `num_short_term_ref_pic_sets`.
	pub short_term_ref_pic_set: Vec<ShortTermRefPicSet>,
	/// `long_term_ref_pics_present_flag`.
	pub long_term_ref_pics_present_flag: bool,
	/// `num_long_term_ref_pics_sps`.
	pub num_long_term_ref_pics_sps: u8,
	/// `lt_ref_pic_poc_lsb_sps[i]`.
	pub lt_ref_pic_poc_lsb_sps: [u32; MAX_LONG_TERM_REF_PICS_SPS],
	/// `used_by_curr_pic_lt_sps_flag[i]`.
	pub used_by_curr_pic_lt_sps_flag: [bool; MAX_LONG_TERM_REF_PICS_SPS],
	/// `sps_temporal_mvp_enabled_flag`.
	pub temporal_mvp_enabled_flag: bool,
	/// `strong_intra_smoothing_enabled_flag`.
	pub strong_intra_smoothing_enabled_flag: bool,
	/// `vui_parameters_present_flag`.
	pub vui_parameters_present_flag: bool,
	/// `vui_parameters`, or the values E.3.1 infers when absent.
	pub vui_parameters: Vui,
	/// `sps_extension_present_flag`.
	pub extension_present_flag: bool,
	/// `sps_range_extension_flag`.
	pub range_extension_flag: bool,
	/// `sps_range_extension`.
	pub range_extension: SpsRangeExtension,
	/// `sps_multilayer_extension_flag`.
	pub multilayer_extension_flag: bool,
	/// `inter_view_mv_vert_constraint_flag`, the whole `sps_multilayer_extension` (F.7.3.2.2.4).
	pub inter_view_mv_vert_constraint_flag: bool,
	/// `sps_3d_extension_flag`; the extension (I.7.3.2.2.5) is read but not kept.
	pub three_d_extension_flag: bool,
	/// `sps_scc_extension_flag`.
	pub scc_extension_flag: bool,
	/// `sps_scc_extension`.
	pub scc_extension: SpsSccExtension,
	/// `sps_extension_4bits`: extension data, which is skipped, follows when nonzero.
	pub extension_4bits: u8,

	/// `MinCbLog2SizeY` (7-10).
	pub min_cb_log2_size_y: u32,
	/// `CtbLog2SizeY` (7-11).
	pub ctb_log2_size_y: u32,
	/// `CtbSizeY` (7-13).
	pub ctb_size_y: u32,
	/// `PicHeightInCtbsY` (7-17).
	pub pic_height_in_ctbs_y: u32,
	/// `PicWidthInCtbsY` (7-15).
	pub pic_width_in_ctbs_y: u32,
	/// `PicSizeInCtbsY` (7-19).
	pub pic_size_in_ctbs_y: u32,
	/// `ChromaArrayType`.
	pub chroma_array_type: u8,
	/// `WpOffsetHalfRangeY` (7-30).
	pub wp_offset_half_range_y: u32,
	/// `WpOffsetHalfRangeC` (7-31).
	pub wp_offset_half_range_c: u32,
	/// `MaxTbLog2SizeY`.
	pub max_tb_log2_size_y: u32,
	/// `PicSizeInSamplesY` (7-22).
	pub pic_size_in_samples_y: u32,
}

impl Sps {
	/// Parses an SPS NAL unit, `nal` opening with its two header bytes, refusing one longer
	/// than `max_bytes` with [`Error::Budget`], and a picture of more luma samples than its
	/// level's `MaxLumaPs` with [`Error::Level`]. A side longer than any level allows is
	/// [`Error::Range`].
	///
	/// An SPS of a layer above the base that inherits its profile from the VPS
	/// (`MultiLayerExtSpsFlag`, F.7.3.2.2.1) is [`Error::Unsupported`].
	pub fn parse(nal: &[u8], max_bytes: usize) -> Result<Self> {
		Self::parse_with(nal, max_bytes, true)
	}

	/// Parses an SPS NAL unit as [`Sps::parse`] does, but checks none of its VUI's values, only
	/// their syntax, and keeps none of them, as though `vui_parameters_present_flag` were 0.
	///
	/// For an SPS whose VUI breaks the specification's value constraints, as some encoders'
	/// do, when the fields outside it are needed. A truncated SPS, or one whose picture is
	/// larger than its level allows, is still refused.
	pub fn parse_without_vui(nal: &[u8], max_bytes: usize) -> Result<Self> {
		Self::parse_with(nal, max_bytes, false)
	}

	/// Reads the `sps_seq_parameter_set_id` of an SPS payload ([`crate::Nalu::payload`]).
	///
	/// [`Parser::parse_sps`] drops the SPS of this id when it refuses a base-layer SPS within its
	/// budget, so a
	/// caller keeping its own copies of the parsed SPSes can drop the same one. It reads only
	/// as far as the id, so it can succeed on a payload that fails to parse; it fails when the
	/// payload ends or its `profile_tier_level` is invalid before the id, or the id is above 15.
	///
	/// [`Parser::parse_sps`]: crate::Parser::parse_sps
	pub fn peek_id(payload: &[u8]) -> Result<u8> {
		let rbsp = rbsp_prefix(payload);
		let mut r = BitReader::new(&rbsp);
		r.skip_bits(4)?;
		let max_sub_layers_minus1 = r.read_bits(3)?;
		r.skip_bits(1)?;
		ProfileTierLevel::read(&mut r, max_sub_layers_minus1)?;
		r.read_ue_max(15)
	}

	fn parse_with(nal: &[u8], max_bytes: usize, vui: bool) -> Result<Self> {
		let nalu = Nalu::new(nal, max_bytes)?;
		if nalu.header.type_ != NaluType::Sps {
			return Err(Error::NalType(nalu.header.type_));
		}
		// 7.4.2.2: a parameter set applies from sub-layer 0.
		ensure(nalu.header.nuh_temporal_id() == 0, "nuh_temporal_id_plus1")?;
		let rbsp = rbsp(nalu.payload(), max_bytes)?;
		let mut r = BitReader::new(&rbsp);
		let mut sps = Self::read(&mut r, nalu.header.nuh_layer_id, vui)?;
		if sps.extension_4bits != 0 {
			finish_with_extension_data(r)?;
		} else {
			r.finish()?;
		}
		if !vui {
			sps.vui_parameters_present_flag = false;
			sps.vui_parameters = Vui::default();
		}
		Ok(sps)
	}

	/// Reads the SPS RBSP up to its trailing bits, checking the VUI's values when `vui` is set.
	fn read(r: &mut BitReader, nuh_layer_id: u8, vui: bool) -> Result<Self> {
		let mut sps = Sps {
			video_parameter_set_id: r.read_bits(4)?,
			max_sub_layers_minus1: r.read_bits(3)?,
			..Default::default()
		};
		// F.7.4.3.2.1: MultiLayerExtSpsFlag.
		if nuh_layer_id > 0 && sps.max_sub_layers_minus1 == 7 {
			return Err(Error::Unsupported("SPS inheriting its profile from the VPS"));
		}
		ensure(
			usize::from(sps.max_sub_layers_minus1) < MAX_SUB_LAYERS,
			"sps_max_sub_layers_minus1",
		)?;
		sps.temporal_id_nesting_flag = r.read_bit()?;
		// 7.4.3.2.1: a single sub-layer is nested.
		ensure(
			sps.max_sub_layers_minus1 > 0 || sps.temporal_id_nesting_flag,
			"sps_temporal_id_nesting_flag",
		)?;
		sps.profile_tier_level = ProfileTierLevel::read(r, sps.max_sub_layers_minus1)?;

		sps.seq_parameter_set_id = r.read_ue_max(15)?;
		sps.chroma_format_idc = r.read_ue_max(3)?;
		if sps.chroma_format_idc == 3 {
			sps.separate_colour_plane_flag = r.read_bit()?;
		}
		sps.chroma_array_type = match sps.separate_colour_plane_flag {
			true => 0,
			false => sps.chroma_format_idc,
		};

		sps.pic_width_in_luma_samples = r.read_ue_bounded(1, MAX_DIMENSION)?;
		sps.pic_height_in_luma_samples = r.read_ue_bounded(1, MAX_DIMENSION)?;

		sps.conformance_window_flag = r.read_bit()?;
		if sps.conformance_window_flag {
			sps.conf_win_left_offset = r.read_ue()?;
			sps.conf_win_right_offset = r.read_ue()?;
			sps.conf_win_top_offset = r.read_ue()?;
			sps.conf_win_bottom_offset = r.read_ue()?;
			// 7.4.3.2.1: the window keeps at least one sample each way.
			let (unit_x, unit_y) = sps.crop_units();
			let crop =
				|a: u32, b: u32, unit: u32| u64::from(a).saturating_add(u64::from(b)).saturating_mul(unit.into());
			ensure(
				crop(sps.conf_win_left_offset, sps.conf_win_right_offset, unit_x) < sps.width().into(),
				"conformance window width",
			)?;
			ensure(
				crop(sps.conf_win_top_offset, sps.conf_win_bottom_offset, unit_y) < sps.height().into(),
				"conformance window height",
			)?;
		}

		sps.bit_depth_luma_minus8 = r.read_ue_max(8)?;
		sps.bit_depth_chroma_minus8 = r.read_ue_max(8)?;
		sps.log2_max_pic_order_cnt_lsb_minus4 = r.read_ue_max(12)?;
		sps.sub_layer_ordering_info_present_flag = r.read_bit()?;

		(
			sps.max_dec_pic_buffering_minus1,
			sps.max_num_reorder_pics,
			sps.max_latency_increase_plus1,
		) = read_sub_layer_ordering(
			r,
			sps.max_sub_layers_minus1,
			sps.sub_layer_ordering_info_present_flag,
			["sps_max_dec_pic_buffering_minus1", "sps_max_num_reorder_pics"],
		)?;

		// A.3: no profile allows a CTB above 64x64 (CtbLog2SizeY 6).
		sps.log2_min_luma_coding_block_size_minus3 = r.read_ue_max(3)?;
		sps.log2_diff_max_min_luma_coding_block_size =
			r.read_ue_max(3 - u32::from(sps.log2_min_luma_coding_block_size_minus3))?;
		sps.min_cb_log2_size_y = u32::from(sps.log2_min_luma_coding_block_size_minus3) + 3;
		sps.ctb_log2_size_y = sps.min_cb_log2_size_y + u32::from(sps.log2_diff_max_min_luma_coding_block_size);
		sps.ctb_size_y = 1 << sps.ctb_log2_size_y;
		// 7.4.3.2.1: the picture is a whole number of minimum coding blocks.
		let min_cb = 1 << sps.min_cb_log2_size_y;
		ensure(
			u32::from(sps.pic_width_in_luma_samples) % min_cb == 0,
			"pic_width_in_luma_samples",
		)?;
		ensure(
			u32::from(sps.pic_height_in_luma_samples) % min_cb == 0,
			"pic_height_in_luma_samples",
		)?;
		sps.pic_width_in_ctbs_y = u32::from(sps.pic_width_in_luma_samples).div_ceil(sps.ctb_size_y);
		sps.pic_height_in_ctbs_y = u32::from(sps.pic_height_in_luma_samples).div_ceil(sps.ctb_size_y);
		sps.pic_size_in_ctbs_y = sps.pic_width_in_ctbs_y * sps.pic_height_in_ctbs_y;
		sps.pic_size_in_samples_y =
			u32::from(sps.pic_width_in_luma_samples) * u32::from(sps.pic_height_in_luma_samples);
		// A.4.1: at most MaxLumaPs samples. Level 8.5 (255) sets no limit, and any other level
		// Table A.8 lacks takes Level 6.2's. As in kodecs-h264, the per-side bound is left to
		// decoders, so remuxers still read such streams.
		let max_luma_ps = match sps.profile_tier_level.general_level_idc {
			255 => None,
			_ => Some(sps.level().unwrap_or(Level::L6_2).max_luma_ps()),
		};
		if max_luma_ps.is_some_and(|max| sps.pic_size_in_samples_y > max) {
			return Err(Error::Level);
		}

		// 7.4.3.2.1: MinTbLog2SizeY < MinCbLog2SizeY, and MaxTbLog2SizeY <= Min(CtbLog2SizeY, 5).
		sps.log2_min_luma_transform_block_size_minus2 = r.read_ue_max(sps.min_cb_log2_size_y - 3)?;
		let min_tb_log2_size_y = u32::from(sps.log2_min_luma_transform_block_size_minus2) + 2;
		sps.log2_diff_max_min_luma_transform_block_size =
			r.read_ue_max(sps.ctb_log2_size_y.min(5) - min_tb_log2_size_y)?;
		sps.max_tb_log2_size_y = min_tb_log2_size_y + u32::from(sps.log2_diff_max_min_luma_transform_block_size);

		sps.max_transform_hierarchy_depth_inter = r.read_ue_max(sps.ctb_log2_size_y - min_tb_log2_size_y)?;
		sps.max_transform_hierarchy_depth_intra = r.read_ue_max(sps.ctb_log2_size_y - min_tb_log2_size_y)?;

		sps.scaling_list_enabled_flag = r.read_bit()?;
		if sps.scaling_list_enabled_flag {
			sps.scaling_list_data_present_flag = r.read_bit()?;
			if sps.scaling_list_data_present_flag {
				sps.scaling_list = ScalingLists::read(r)?;
			}
		}

		sps.amp_enabled_flag = r.read_bit()?;
		sps.sample_adaptive_offset_enabled_flag = r.read_bit()?;

		sps.pcm_enabled_flag = r.read_bit()?;
		if sps.pcm_enabled_flag {
			sps.pcm_sample_bit_depth_luma_minus1 = r.read_bits(4)?;
			sps.pcm_sample_bit_depth_chroma_minus1 = r.read_bits(4)?;
			// 7.4.3.2.1: PCM samples are no deeper than the picture's.
			ensure(
				sps.pcm_sample_bit_depth_luma_minus1 <= sps.bit_depth_luma_minus8 + 7,
				"pcm_sample_bit_depth_luma_minus1",
			)?;
			ensure(
				sps.pcm_sample_bit_depth_chroma_minus1 <= sps.bit_depth_chroma_minus8 + 7,
				"pcm_sample_bit_depth_chroma_minus1",
			)?;
			sps.log2_min_pcm_luma_coding_block_size_minus3 = r.read_ue_max(2)?;
			sps.log2_diff_max_min_pcm_luma_coding_block_size = r.read_ue_max(2)?;
			sps.pcm_loop_filter_disabled_flag = r.read_bit()?;
		}

		sps.num_short_term_ref_pic_sets = r.read_ue_max(64)?;
		let max_pics = sps.max_dec_pic_buffering_minus1[usize::from(sps.max_sub_layers_minus1)];
		for i in 0..sps.num_short_term_ref_pic_sets {
			let st = ShortTermRefPicSet::read(
				r,
				&sps.short_term_ref_pic_set,
				i,
				sps.num_short_term_ref_pic_sets,
				max_pics,
			)?;
			sps.short_term_ref_pic_set.push(st);
		}

		sps.long_term_ref_pics_present_flag = r.read_bit()?;
		if sps.long_term_ref_pics_present_flag {
			sps.num_long_term_ref_pics_sps = r.read_ue_max(MAX_LONG_TERM_REF_PICS_SPS as u32)?;
			let bits = u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4;
			for i in 0..usize::from(sps.num_long_term_ref_pics_sps) {
				sps.lt_ref_pic_poc_lsb_sps[i] = r.read_bits(bits)?;
				sps.used_by_curr_pic_lt_sps_flag[i] = r.read_bit()?;
			}
		}

		sps.temporal_mvp_enabled_flag = r.read_bit()?;
		sps.strong_intra_smoothing_enabled_flag = r.read_bit()?;

		sps.wp_offset_half_range_y = 1 << 7;
		sps.wp_offset_half_range_c = 1 << 7;
		sps.vui_parameters_present_flag = r.read_bit()?;
		if sps.vui_parameters_present_flag {
			sps.vui_parameters = Vui::read(r, sps.max_sub_layers_minus1, vui)?;
		}

		sps.extension_present_flag = r.read_bit()?;
		if sps.extension_present_flag {
			sps.range_extension_flag = r.read_bit()?;
			sps.multilayer_extension_flag = r.read_bit()?;
			sps.three_d_extension_flag = r.read_bit()?;
			sps.scc_extension_flag = r.read_bit()?;
			sps.extension_4bits = r.read_bits(4)?;
		}
		if sps.range_extension_flag {
			let ext = &mut sps.range_extension;
			ext.transform_skip_rotation_enabled_flag = r.read_bit()?;
			ext.transform_skip_context_enabled_flag = r.read_bit()?;
			ext.implicit_rdpcm_enabled_flag = r.read_bit()?;
			ext.explicit_rdpcm_enabled_flag = r.read_bit()?;
			ext.extended_precision_processing_flag = r.read_bit()?;
			ext.intra_smoothing_disabled_flag = r.read_bit()?;
			ext.high_precision_offsets_enabled_flag = r.read_bit()?;
			ext.persistent_rice_adaptation_enabled_flag = r.read_bit()?;
			ext.cabac_bypass_alignment_enabled_flag = r.read_bit()?;
		}
		if sps.multilayer_extension_flag {
			sps.inter_view_mv_vert_constraint_flag = r.read_bit()?;
		}
		if sps.three_d_extension_flag {
			// sps_3d_extension (I.7.3.2.2.5), for d = 0 then d = 1.
			r.skip_bits(2)?;
			r.read_ue::<u32>()?;
			r.skip_bits(4)?;
			r.skip_bits(3)?;
			r.read_ue::<u32>()?;
			r.skip_bits(5)?;
		}
		if sps.scc_extension_flag {
			sps.scc_extension = Self::read_scc_extension(r, &sps)?;
		}

		// (7-30) and (7-31).
		if sps.range_extension.high_precision_offsets_enabled_flag {
			sps.wp_offset_half_range_y = 1 << (sps.bit_depth_luma_minus8 + 7);
			sps.wp_offset_half_range_c = 1 << (sps.bit_depth_chroma_minus8 + 7);
		}
		Ok(sps)
	}

	/// `sps_scc_extension` (7.3.2.2.3).
	fn read_scc_extension(r: &mut BitReader, sps: &Sps) -> Result<SpsSccExtension> {
		let mut scc = SpsSccExtension {
			curr_pic_ref_enabled_flag: r.read_bit()?,
			palette_mode_enabled_flag: r.read_bit()?,
			..Default::default()
		};
		if scc.palette_mode_enabled_flag {
			scc.palette_max_size = r.read_ue_max(64)?;
			// 7.4.3.3.8: PaletteMaxPredictorSize is at most 128.
			scc.delta_palette_max_predictor_size = r.read_ue_max(128 - u32::from(scc.palette_max_size))?;
			scc.palette_predictor_initializers_present_flag = r.read_bit()?;
			if scc.palette_predictor_initializers_present_flag {
				let max_predictor_size =
					u32::from(scc.palette_max_size) + u32::from(scc.delta_palette_max_predictor_size);
				ensure(
					max_predictor_size > 0,
					"sps_palette_predictor_initializers_present_flag",
				)?;
				scc.num_palette_predictor_initializers_minus1 = r.read_ue_max(max_predictor_size - 1)?;
				let components = if sps.chroma_format_idc == 0 { 1 } else { 3 };
				for (comp, entries) in scc
					.palette_predictor_initializer
					.iter_mut()
					.take(components)
					.enumerate()
				{
					let bits = match comp {
						0 => sps.bit_depth_luma_minus8,
						_ => sps.bit_depth_chroma_minus8,
					} + 8;
					*entries = (0..=scc.num_palette_predictor_initializers_minus1)
						.map(|_| r.read_bits(bits.into()))
						.collect::<std::result::Result<_, _>>()?;
				}
			}
		}
		scc.motion_vector_resolution_control_idc = r.read_bits(2)?;
		// 7.4.3.3.8: 3 is reserved.
		ensure(
			scc.motion_vector_resolution_control_idc != 3,
			"motion_vector_resolution_control_idc",
		)?;
		scc.intra_boundary_filtering_disabled_flag = r.read_bit()?;
		Ok(scc)
	}

	/// The coded width in luma samples.
	pub fn width(&self) -> u32 {
		self.pic_width_in_luma_samples.into()
	}

	/// The coded height in luma samples.
	pub fn height(&self) -> u32 {
		self.pic_height_in_luma_samples.into()
	}

	/// `SubWidthC` and `SubHeightC` (Table 6-1), the units of the conformance window offsets.
	fn crop_units(&self) -> (u32, u32) {
		match self.chroma_array_type {
			1 => (2, 2),
			2 => (2, 1),
			_ => (1, 1),
		}
	}

	/// The conformance cropping window pictures are output with (7.4.3.2.1).
	pub fn visible_rectangle(&self) -> Rect<u32> {
		let (unit_x, unit_y) = self.crop_units();
		let left = unit_x.saturating_mul(self.conf_win_left_offset);
		let right = unit_x.saturating_mul(self.conf_win_right_offset);
		let top = unit_y.saturating_mul(self.conf_win_top_offset);
		let bottom = unit_y.saturating_mul(self.conf_win_bottom_offset);
		Rect {
			min: Point { x: left, y: top },
			max: Point {
				x: self.width().saturating_sub(right),
				y: self.height().saturating_sub(bottom),
			},
		}
	}

	/// The level `general_level_idc` names, `None` for a value Table A.8 lacks.
	pub fn level(&self) -> Option<Level> {
		self.profile_tier_level.level()
	}

	/// `MaxDpbSize` (A-2): the most pictures the level lets the DPB hold at this picture size,
	/// at the largest level's limits when `general_level_idc` is unknown.
	pub fn max_dpb_size(&self) -> usize {
		let max_luma_ps = self.level().unwrap_or(Level::L6_2).max_luma_ps();
		// A.4.2: maxDpbPicBuf is 7 for the profiles that allow the current picture as a
		// reference, the screen content coding ones (A.3.7, A.3.8), and 6 for the rest. A stream
		// that sets the flag is in such a profile whatever it signals.
		let scc = self.profile_tier_level.general.is(&[9, 11]) || self.scc_extension.curr_pic_ref_enabled_flag;
		let max_dpb_pic_buf = if scc { 7 } else { 6 };
		let size = self.pic_size_in_samples_y;
		let max = if size <= max_luma_ps >> 2 {
			4 * max_dpb_pic_buf
		} else if size <= max_luma_ps >> 1 {
			2 * max_dpb_pic_buf
		} else if size <= (3 * max_luma_ps) >> 2 {
			4 * max_dpb_pic_buf / 3
		} else {
			max_dpb_pic_buf
		};
		max.min(MAX_PICS)
	}
}
