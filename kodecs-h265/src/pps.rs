use std::sync::Arc;

use crate::bits::{BitReader, ensure, finish_with_extension_data, rbsp_prefix};
use crate::scaling::ScalingLists;
use crate::{Error, Result, Sps};

/// The most tile columns and rows any level allows (Table A.8).
pub(crate) const MAX_TILE_COLUMNS: usize = 20;
pub(crate) const MAX_TILE_ROWS: usize = 22;

/// `pps_range_extension` (7.3.2.3.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PpsRangeExtension {
	/// `log2_max_transform_skip_block_size_minus2`.
	pub log2_max_transform_skip_block_size_minus2: u8,
	/// `cross_component_prediction_enabled_flag`.
	pub cross_component_prediction_enabled_flag: bool,
	/// `chroma_qp_offset_list_enabled_flag`.
	pub chroma_qp_offset_list_enabled_flag: bool,
	/// `diff_cu_chroma_qp_offset_depth`.
	pub diff_cu_chroma_qp_offset_depth: u8,
	/// `chroma_qp_offset_list_len_minus1`.
	pub chroma_qp_offset_list_len_minus1: u8,
	/// `cb_qp_offset_list[i]`.
	pub cb_qp_offset_list: [i8; 6],
	/// `cr_qp_offset_list[i]`.
	pub cr_qp_offset_list: [i8; 6],
	/// `log2_sao_offset_scale_luma`.
	pub log2_sao_offset_scale_luma: u8,
	/// `log2_sao_offset_scale_chroma`.
	pub log2_sao_offset_scale_chroma: u8,
}

/// `pps_scc_extension` (7.3.2.3.3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PpsSccExtension {
	/// `pps_curr_pic_ref_enabled_flag`.
	pub curr_pic_ref_enabled_flag: bool,
	/// `residual_adaptive_colour_transform_enabled_flag`.
	pub residual_adaptive_colour_transform_enabled_flag: bool,
	/// `pps_slice_act_qp_offsets_present_flag`.
	pub slice_act_qp_offsets_present_flag: bool,
	/// `pps_act_y_qp_offset_plus5`.
	pub act_y_qp_offset_plus5: i8,
	/// `pps_act_cb_qp_offset_plus5`.
	pub act_cb_qp_offset_plus5: i8,
	/// `pps_act_cr_qp_offset_plus3`.
	pub act_cr_qp_offset_plus3: i8,
	/// `pps_palette_predictor_initializers_present_flag`.
	pub palette_predictor_initializers_present_flag: bool,
	/// `pps_num_palette_predictor_initializers`.
	pub num_palette_predictor_initializers: u8,
	/// `monochrome_palette_flag`.
	pub monochrome_palette_flag: bool,
	/// `luma_bit_depth_entry_minus8`.
	pub luma_bit_depth_entry_minus8: u8,
	/// `chroma_bit_depth_entry_minus8`.
	pub chroma_bit_depth_entry_minus8: u8,
	/// `pps_palette_predictor_initializer[comp][i]`, one list per colour component coded.
	pub palette_predictor_initializer: [Vec<u16>; 3],
}

/// A picture parameter set (7.3.2.3.1), with the SPS it was parsed against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pps {
	/// `pps_pic_parameter_set_id`.
	pub pic_parameter_set_id: u8,
	/// `pps_seq_parameter_set_id`.
	pub seq_parameter_set_id: u8,
	/// `dependent_slice_segments_enabled_flag`.
	pub dependent_slice_segments_enabled_flag: bool,
	/// `output_flag_present_flag`.
	pub output_flag_present_flag: bool,
	/// `num_extra_slice_header_bits`.
	pub num_extra_slice_header_bits: u8,
	/// `sign_data_hiding_enabled_flag`.
	pub sign_data_hiding_enabled_flag: bool,
	/// `cabac_init_present_flag`.
	pub cabac_init_present_flag: bool,
	/// `num_ref_idx_l0_default_active_minus1`.
	pub num_ref_idx_l0_default_active_minus1: u8,
	/// `num_ref_idx_l1_default_active_minus1`.
	pub num_ref_idx_l1_default_active_minus1: u8,
	/// `init_qp_minus26`.
	pub init_qp_minus26: i8,
	/// `constrained_intra_pred_flag`.
	pub constrained_intra_pred_flag: bool,
	/// `transform_skip_enabled_flag`.
	pub transform_skip_enabled_flag: bool,
	/// `cu_qp_delta_enabled_flag`.
	pub cu_qp_delta_enabled_flag: bool,
	/// `diff_cu_qp_delta_depth`.
	pub diff_cu_qp_delta_depth: u8,
	/// `pps_cb_qp_offset`.
	pub cb_qp_offset: i8,
	/// `pps_cr_qp_offset`.
	pub cr_qp_offset: i8,
	/// `pps_slice_chroma_qp_offsets_present_flag`.
	pub slice_chroma_qp_offsets_present_flag: bool,
	/// `weighted_pred_flag`.
	pub weighted_pred_flag: bool,
	/// `weighted_bipred_flag`.
	pub weighted_bipred_flag: bool,
	/// `transquant_bypass_enabled_flag`.
	pub transquant_bypass_enabled_flag: bool,
	/// `tiles_enabled_flag`.
	pub tiles_enabled_flag: bool,
	/// `entropy_coding_sync_enabled_flag`.
	pub entropy_coding_sync_enabled_flag: bool,
	/// `num_tile_columns_minus1`.
	pub num_tile_columns_minus1: u8,
	/// `num_tile_rows_minus1`.
	pub num_tile_rows_minus1: u8,
	/// `uniform_spacing_flag`, inferred set without tiles.
	pub uniform_spacing_flag: bool,
	/// `colBd`'s widths (6.5.1): `column_width_minus1[i]`, signalled or derived, for every column.
	pub column_width_minus1: [u32; MAX_TILE_COLUMNS],
	/// `rowBd`'s heights (6.5.1): `row_height_minus1[i]`, signalled or derived, for every row.
	pub row_height_minus1: [u32; MAX_TILE_ROWS],
	/// `loop_filter_across_tiles_enabled_flag`, inferred set without tiles.
	pub loop_filter_across_tiles_enabled_flag: bool,
	/// `pps_loop_filter_across_slices_enabled_flag`.
	pub loop_filter_across_slices_enabled_flag: bool,
	/// `deblocking_filter_control_present_flag`.
	pub deblocking_filter_control_present_flag: bool,
	/// `deblocking_filter_override_enabled_flag`.
	pub deblocking_filter_override_enabled_flag: bool,
	/// `pps_deblocking_filter_disabled_flag`.
	pub deblocking_filter_disabled_flag: bool,
	/// `pps_beta_offset_div2`.
	pub beta_offset_div2: i8,
	/// `pps_tc_offset_div2`.
	pub tc_offset_div2: i8,
	/// `pps_scaling_list_data_present_flag`.
	pub scaling_list_data_present_flag: bool,
	/// The scaling lists signalled, or the SPS's when not (7.4.3.3.1).
	pub scaling_list: ScalingLists,
	/// `lists_modification_present_flag`.
	pub lists_modification_present_flag: bool,
	/// `log2_parallel_merge_level_minus2`.
	pub log2_parallel_merge_level_minus2: u8,
	/// `slice_segment_header_extension_present_flag`.
	pub slice_segment_header_extension_present_flag: bool,
	/// `pps_extension_present_flag`.
	pub extension_present_flag: bool,
	/// `pps_range_extension_flag`.
	pub range_extension_flag: bool,
	/// `pps_range_extension`.
	pub range_extension: PpsRangeExtension,
	/// `pps_scc_extension_flag`.
	pub scc_extension_flag: bool,
	/// `pps_scc_extension`.
	pub scc_extension: PpsSccExtension,
	/// `pps_extension_4bits`: extension data, which is skipped, follows when nonzero.
	pub extension_4bits: u8,

	/// `QpBdOffsetY` (7-5).
	pub qp_bd_offset_y: u32,
	/// The SPS this PPS was parsed against.
	pub sps: Arc<Sps>,
}

impl Pps {
	/// Reads the `pps_pic_parameter_set_id` of a PPS payload ([`crate::Nalu::payload`]).
	///
	/// [`Parser::parse_pps`] drops the PPS of this id when it refuses a base-layer PPS within its
	/// budget, so a
	/// caller keeping its own copies of the parsed PPSes can drop the same one. It reads only
	/// the id, so it can succeed on a payload that fails to parse; it fails when the payload
	/// ends before the id or the id is above 63.
	///
	/// [`Parser::parse_pps`]: crate::Parser::parse_pps
	pub fn peek_id(payload: &[u8]) -> Result<u8> {
		BitReader::new(&rbsp_prefix(payload)).read_ue_max(63)
	}

	/// Reads a PPS payload against `sps`, which its `pps_seq_parameter_set_id` named.
	pub(crate) fn read(r: &mut BitReader, pic_parameter_set_id: u8, sps: Arc<Sps>) -> Result<Self> {
		let mut pps = Pps {
			pic_parameter_set_id,
			seq_parameter_set_id: sps.seq_parameter_set_id,
			dependent_slice_segments_enabled_flag: r.read_bit()?,
			output_flag_present_flag: r.read_bit()?,
			num_extra_slice_header_bits: r.read_bits(3)?,
			sign_data_hiding_enabled_flag: r.read_bit()?,
			cabac_init_present_flag: r.read_bit()?,
			// 7.4.3.3.1
			num_ref_idx_l0_default_active_minus1: r.read_ue_max(14)?,
			num_ref_idx_l1_default_active_minus1: r.read_ue_max(14)?,
			init_qp_minus26: 0,
			constrained_intra_pred_flag: false,
			transform_skip_enabled_flag: false,
			cu_qp_delta_enabled_flag: false,
			diff_cu_qp_delta_depth: 0,
			cb_qp_offset: 0,
			cr_qp_offset: 0,
			slice_chroma_qp_offsets_present_flag: false,
			weighted_pred_flag: false,
			weighted_bipred_flag: false,
			transquant_bypass_enabled_flag: false,
			tiles_enabled_flag: false,
			entropy_coding_sync_enabled_flag: false,
			num_tile_columns_minus1: 0,
			num_tile_rows_minus1: 0,
			uniform_spacing_flag: true,
			column_width_minus1: [0; MAX_TILE_COLUMNS],
			row_height_minus1: [0; MAX_TILE_ROWS],
			loop_filter_across_tiles_enabled_flag: true,
			loop_filter_across_slices_enabled_flag: false,
			deblocking_filter_control_present_flag: false,
			deblocking_filter_override_enabled_flag: false,
			deblocking_filter_disabled_flag: false,
			beta_offset_div2: 0,
			tc_offset_div2: 0,
			scaling_list_data_present_flag: false,
			scaling_list: sps.scaling_list.clone(),
			lists_modification_present_flag: false,
			log2_parallel_merge_level_minus2: 0,
			slice_segment_header_extension_present_flag: false,
			extension_present_flag: false,
			range_extension_flag: false,
			range_extension: Default::default(),
			scc_extension_flag: false,
			scc_extension: Default::default(),
			extension_4bits: 0,
			qp_bd_offset_y: 6 * u32::from(sps.bit_depth_luma_minus8),
			sps: Arc::clone(&sps),
		};

		let qp_bd_offset_y = pps.qp_bd_offset_y as i32;
		pps.init_qp_minus26 = r.read_se_bounded(-(26 + qp_bd_offset_y), 25)?;
		pps.constrained_intra_pred_flag = r.read_bit()?;
		pps.transform_skip_enabled_flag = r.read_bit()?;
		pps.cu_qp_delta_enabled_flag = r.read_bit()?;
		if pps.cu_qp_delta_enabled_flag {
			pps.diff_cu_qp_delta_depth = r.read_ue_max(sps.log2_diff_max_min_luma_coding_block_size.into())?;
		}
		pps.cb_qp_offset = r.read_se_bounded(-12, 12)?;
		pps.cr_qp_offset = r.read_se_bounded(-12, 12)?;
		pps.slice_chroma_qp_offsets_present_flag = r.read_bit()?;
		pps.weighted_pred_flag = r.read_bit()?;
		pps.weighted_bipred_flag = r.read_bit()?;
		pps.transquant_bypass_enabled_flag = r.read_bit()?;
		pps.tiles_enabled_flag = r.read_bit()?;
		pps.entropy_coding_sync_enabled_flag = r.read_bit()?;

		if pps.tiles_enabled_flag {
			pps.read_tiles(r, &sps)?;
		} else {
			pps.column_width_minus1[0] = sps.pic_width_in_ctbs_y - 1;
			pps.row_height_minus1[0] = sps.pic_height_in_ctbs_y - 1;
		}

		pps.loop_filter_across_slices_enabled_flag = r.read_bit()?;
		pps.deblocking_filter_control_present_flag = r.read_bit()?;
		if pps.deblocking_filter_control_present_flag {
			pps.deblocking_filter_override_enabled_flag = r.read_bit()?;
			pps.deblocking_filter_disabled_flag = r.read_bit()?;
			if !pps.deblocking_filter_disabled_flag {
				pps.beta_offset_div2 = r.read_se_bounded(-6, 6)?;
				pps.tc_offset_div2 = r.read_se_bounded(-6, 6)?;
			}
		}

		pps.scaling_list_data_present_flag = r.read_bit()?;
		if pps.scaling_list_data_present_flag {
			// 7.4.3.3.1: only with scaling lists enabled.
			ensure(sps.scaling_list_enabled_flag, "pps_scaling_list_data_present_flag")?;
			pps.scaling_list = ScalingLists::read(r)?;
		}

		pps.lists_modification_present_flag = r.read_bit()?;
		pps.log2_parallel_merge_level_minus2 = r.read_ue_max(sps.ctb_log2_size_y - 2)?;
		pps.slice_segment_header_extension_present_flag = r.read_bit()?;

		pps.extension_present_flag = r.read_bit()?;
		if pps.extension_present_flag {
			pps.range_extension_flag = r.read_bit()?;
			let multilayer_extension_flag = r.read_bit()?;
			let three_d_extension_flag = r.read_bit()?;
			pps.scc_extension_flag = r.read_bit()?;
			pps.extension_4bits = r.read_bits(4)?;
			if pps.range_extension_flag {
				pps.read_range_extension(r, &sps)?;
			}
			if multilayer_extension_flag {
				return Err(Error::Unsupported("pps_multilayer_extension"));
			}
			if three_d_extension_flag {
				return Err(Error::Unsupported("pps_3d_extension"));
			}
			if pps.scc_extension_flag {
				pps.read_scc_extension(r, &sps)?;
			}
		}
		Ok(pps)
	}

	/// The tile partitioning: its syntax, then `colBd` and `rowBd`'s sizes (6.5.1).
	fn read_tiles(&mut self, r: &mut BitReader, sps: &Sps) -> Result<()> {
		self.num_tile_columns_minus1 = r.read_ue_max(sps.pic_width_in_ctbs_y - 1)?;
		self.num_tile_rows_minus1 = r.read_ue_max(sps.pic_height_in_ctbs_y - 1)?;
		ensure(
			usize::from(self.num_tile_columns_minus1) < MAX_TILE_COLUMNS,
			"num_tile_columns_minus1",
		)?;
		ensure(
			usize::from(self.num_tile_rows_minus1) < MAX_TILE_ROWS,
			"num_tile_rows_minus1",
		)?;
		// 7.4.3.3.1: tiles split the picture somewhere.
		ensure(
			self.num_tile_columns_minus1 > 0 || self.num_tile_rows_minus1 > 0,
			"num_tile_columns_minus1",
		)?;

		self.uniform_spacing_flag = r.read_bit()?;
		let columns = usize::from(self.num_tile_columns_minus1) + 1;
		let rows = usize::from(self.num_tile_rows_minus1) + 1;
		if self.uniform_spacing_flag {
			// (6-3) and (6-4).
			let uniform = |sizes: &mut [u32], total: u32| {
				let count = sizes.len() as u32;
				for (i, size) in sizes.iter_mut().enumerate() {
					let i = i as u32;
					*size = ((i + 1) * total) / count - (i * total) / count - 1;
				}
			};
			uniform(&mut self.column_width_minus1[..columns], sps.pic_width_in_ctbs_y);
			uniform(&mut self.row_height_minus1[..rows], sps.pic_height_in_ctbs_y);
		} else {
			// Each size leaves at least one CTB for every tile after it, and the last takes the rest.
			let explicit = |r: &mut BitReader, sizes: &mut [u32], total: u32| -> Result<()> {
				let last = sizes.len() - 1;
				let mut left = total;
				for (i, size) in sizes[..last].iter_mut().enumerate() {
					*size = r.read_ue_max(left - (last - i) as u32 - 1)?;
					left -= *size + 1;
				}
				sizes[last] = left - 1;
				Ok(())
			};
			explicit(r, &mut self.column_width_minus1[..columns], sps.pic_width_in_ctbs_y)?;
			explicit(r, &mut self.row_height_minus1[..rows], sps.pic_height_in_ctbs_y)?;
		}
		self.loop_filter_across_tiles_enabled_flag = r.read_bit()?;
		Ok(())
	}

	/// `pps_range_extension` (7.3.2.3.2).
	fn read_range_extension(&mut self, r: &mut BitReader, sps: &Sps) -> Result<()> {
		let ext = &mut self.range_extension;
		if self.transform_skip_enabled_flag {
			ext.log2_max_transform_skip_block_size_minus2 = r.read_ue_max(sps.max_tb_log2_size_y - 2)?;
		}
		ext.cross_component_prediction_enabled_flag = r.read_bit()?;
		// 7.4.3.3.2: cross-component prediction needs 4:4:4.
		ensure(
			!ext.cross_component_prediction_enabled_flag || sps.chroma_array_type == 3,
			"cross_component_prediction_enabled_flag",
		)?;
		ext.chroma_qp_offset_list_enabled_flag = r.read_bit()?;
		if ext.chroma_qp_offset_list_enabled_flag {
			ext.diff_cu_chroma_qp_offset_depth = r.read_ue_max(sps.log2_diff_max_min_luma_coding_block_size.into())?;
			ext.chroma_qp_offset_list_len_minus1 = r.read_ue_max(5)?;
			for i in 0..=usize::from(ext.chroma_qp_offset_list_len_minus1) {
				ext.cb_qp_offset_list[i] = r.read_se_bounded(-12, 12)?;
				ext.cr_qp_offset_list[i] = r.read_se_bounded(-12, 12)?;
			}
		}
		// 7.4.3.3.2: up to Max(0, BitDepth - 10).
		ext.log2_sao_offset_scale_luma = r.read_ue_max(u32::from(sps.bit_depth_luma_minus8.saturating_sub(2)))?;
		ext.log2_sao_offset_scale_chroma = r.read_ue_max(u32::from(sps.bit_depth_chroma_minus8.saturating_sub(2)))?;
		Ok(())
	}

	/// `pps_scc_extension` (7.3.2.3.3).
	fn read_scc_extension(&mut self, r: &mut BitReader, sps: &Sps) -> Result<()> {
		let scc = &mut self.scc_extension;
		scc.curr_pic_ref_enabled_flag = r.read_bit()?;
		scc.residual_adaptive_colour_transform_enabled_flag = r.read_bit()?;
		if scc.residual_adaptive_colour_transform_enabled_flag {
			scc.slice_act_qp_offsets_present_flag = r.read_bit()?;
			scc.act_y_qp_offset_plus5 = r.read_se_bounded(-7, 17)?;
			scc.act_cb_qp_offset_plus5 = r.read_se_bounded(-7, 17)?;
			scc.act_cr_qp_offset_plus3 = r.read_se_bounded(-9, 15)?;
		}

		scc.palette_predictor_initializers_present_flag = r.read_bit()?;
		if scc.palette_predictor_initializers_present_flag {
			let sps_scc = &sps.scc_extension;
			let max = u32::from(sps_scc.palette_max_size) + u32::from(sps_scc.delta_palette_max_predictor_size);
			scc.num_palette_predictor_initializers = r.read_ue_max(max)?;
			if scc.num_palette_predictor_initializers > 0 {
				scc.monochrome_palette_flag = r.read_bit()?;
				// 7.4.3.3.3: the entries are as deep as the samples.
				let luma = u32::from(sps.bit_depth_luma_minus8);
				scc.luma_bit_depth_entry_minus8 = r.read_ue_bounded(luma, luma)?;
				if !scc.monochrome_palette_flag {
					let chroma = u32::from(sps.bit_depth_chroma_minus8);
					scc.chroma_bit_depth_entry_minus8 = r.read_ue_bounded(chroma, chroma)?;
				}
				let components = if scc.monochrome_palette_flag { 1 } else { 3 };
				for (comp, entries) in scc
					.palette_predictor_initializer
					.iter_mut()
					.take(components)
					.enumerate()
				{
					let bits = match comp {
						0 => scc.luma_bit_depth_entry_minus8,
						_ => scc.chroma_bit_depth_entry_minus8,
					} + 8;
					*entries = (0..scc.num_palette_predictor_initializers)
						.map(|_| r.read_bits(bits.into()))
						.collect::<std::result::Result<_, _>>()?;
				}
			}
		}
		Ok(())
	}

	/// Reads the trailing bits after the PPS RBSP, skipping any extension data before them.
	pub(crate) fn finish(&self, r: BitReader) -> Result<()> {
		match self.extension_4bits {
			0 => Ok(r.finish()?),
			_ => finish_with_extension_data(r),
		}
	}
}
