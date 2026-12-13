use std::io::Cursor;
use std::sync::Arc;

use super::*;

/// The byte budget the tests parse under, larger than any unit they hold.
pub(crate) const MAX_BYTES: usize = 1 << 20;

/// The streams under `tests/data`: libx265's, and a camera's from an MPEG-TS capture.
pub(crate) const FIXTURES: [&str; 7] = [
	"main10_64x64_hdr10_5f.h265",
	"main444_64x64_scaling_5f.h265",
	"main_200x130_wpp_slices_5f.h265",
	"main_32x32_lossless_2f.h265",
	"main_64x64_bframes_10f.h265",
	"main_64x64_weightp_8f.h265",
	"poc_hevc_ts.h265",
];

pub(crate) fn fixture(name: &str) -> Vec<u8> {
	std::fs::read(format!(
		"{}/tests/data/{name}",
		std::env::var("CARGO_MANIFEST_DIR").unwrap()
	))
	.unwrap()
}

/// Every parameter set and slice segment of every fixture parses, against the parameter
/// sets before it.
#[test]
fn fixtures_parse() {
	for name in FIXTURES {
		let data = fixture(name);
		let mut parser = Parser::new(MAX_BYTES);
		let mut cursor = Cursor::new(&data[..]);
		let mut slices = 0;
		while let Ok(nalu) = Nalu::next(&mut cursor, MAX_BYTES) {
			match nalu.header.type_ {
				NaluType::Vps => drop(parser.parse_vps(&nalu).unwrap()),
				NaluType::Sps => drop(parser.parse_sps(&nalu).unwrap()),
				NaluType::Pps => drop(parser.parse_pps(&nalu).unwrap()),
				kind if kind.is_slice() => {
					let slice = parser.parse_slice_header(nalu).unwrap();
					let pps = parser.get_pps(slice.header.pic_parameter_set_id).unwrap();
					assert!(slice.header.segment_address < pps.sps.pic_size_in_ctbs_y);
					slices += 1;
				}
				_ => {}
			}
		}
		assert!(slices > 0, "{name} holds slices");
	}
}

/// Parameter sets from encoders and cameras, which moq-dev/moq's tests also carry.
mod vectors {
	/// A 1280x720 Main x265 encode's VPS.
	pub const VPS: &[u8] = &[
		0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
		0x03, 0x00, 0x5d, 0x95, 0x98, 0x09,
	];
	/// The same encode's SPS.
	pub const SPS: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d,
		0xa0, 0x02, 0x80, 0x80, 0x2d, 0x16, 0x59, 0x59, 0xa4, 0x93, 0x2b, 0xc0, 0x5a, 0x02, 0x00, 0x00, 0x03, 0x00,
		0x02, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x10,
	];
	/// The same encode's PPS.
	pub const PPS: &[u8] = &[0x44, 0x01, 0xc1, 0x72, 0xb4, 0x62, 0x40];

	/// The base-layer SPS of a 128x64 two-view MV-HEVC x265 encode.
	pub const MV_SPS: &[u8] = &[
		0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9f, 0xa8, 0x00, 0x00, 0x03, 0x00, 0x00, 0x1e, 0xa0,
		0x10, 0x20, 0x41, 0x65, 0xba, 0x92, 0x4c, 0xae, 0x01, 0x00, 0x00, 0x03, 0x03, 0xe8, 0x00, 0x00, 0x61, 0xa8,
		0x14, 0x04,
	];
	/// The same encode's second-view SPS, which inherits its profile from the VPS.
	pub const MV_SPS_LAYER1: &[u8] = &[0x42, 0x09, 0x0e, 0x85, 0x92, 0x4c, 0xae, 0x00, 0x50, 0x30];
	/// The same encode's second-view PPS.
	pub const MV_PPS_LAYER1: &[u8] = &[0x44, 0x09, 0x48, 0x57, 0x2b, 0x02, 0x2a, 0x01, 0x40];

	/// A 64x64 Main 10 x265 encode with BT.2020 primaries, PQ transfer, and BT.2020 matrix.
	pub const SPS_HDR10: &[u8] = &[
		0x42, 0x01, 0x01, 0x02, 0x20, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x1e,
		0xa0, 0x20, 0x81, 0x04, 0xd9, 0x65, 0x65, 0x4a, 0x4c, 0x2f, 0x01, 0x6a, 0x12, 0x20, 0x12, 0x08, 0x00, 0x00,
		0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x40,
	];
	/// A 64x64, 25 fps x265 encode with a B-pyramid and HRD parameters.
	pub const SPS_PYRAMID: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x3c,
		0xa0, 0x20, 0x81, 0x05, 0x96, 0x56, 0x59, 0x24, 0xca, 0xf0, 0x16, 0x80, 0x80, 0x00, 0x00, 0x03, 0x00, 0x80,
		0x00, 0x00, 0x0c, 0xb0, 0x0a, 0x48, 0x2f, 0x00, 0x07, 0xa1, 0x20, 0x00, 0xf4, 0x24, 0x40,
	];
	/// An IP camera's 1920x1080 SPS, whose VUI zeroes `matrix_coeffs` on 4:2:0, which E.3.1
	/// forbids and decoders accept.
	pub const SPS_ZERO_COLOUR: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
		0x96, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xcb, 0x8a, 0xad, 0x3b, 0xa2, 0x4b, 0xb9, 0x08, 0x00, 0x00, 0x03,
		0x00, 0x20, 0x05, 0x26, 0x5c, 0x00, 0x33, 0x7f, 0x98, 0x01,
	];
	/// A 1280x720, 60 fps hevc_nvenc encode.
	pub const SPS_NVENC: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78,
		0xa0, 0x02, 0x80, 0x80, 0x2e, 0x1f, 0x13, 0x96, 0x5d, 0x29, 0x08, 0x46, 0x45, 0xd5, 0x0c, 0x04, 0x04, 0x00,
		0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xf1, 0x80, 0x17, 0x79, 0x44, 0x00, 0x02, 0xdc, 0x6c, 0x00,
		0x00, 0x2d, 0xc6, 0xc0, 0x40,
	];
	/// A 1440x1080 hevc_nvenc encode with 4:3 samples.
	pub const SPS_ANAMORPHIC: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78,
		0xa0, 0x02, 0xd0, 0x80, 0x11, 0x07, 0xcb, 0x96, 0x5d, 0x29, 0x08, 0x46, 0x45, 0xd5, 0x0c, 0x38, 0x04, 0x00,
		0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0x79, 0x80, 0x17, 0x79, 0x44, 0x00, 0x02, 0xdc, 0x6c, 0x00,
		0x00, 0xf4, 0x24, 0x04,
	];
	/// x265 with three sub-layers: sub-layer 0 signals its profile, sub-layer 1 its level.
	pub const SPS_SUB_LAYERS: &[u8] = &[
		0x42, 0x01, 0x05, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d,
		0x90, 0x00, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d, 0xa0,
		0x02, 0x80, 0x80, 0x2d, 0x16, 0x51, 0x59, 0xa4, 0x93, 0x2b, 0xc0, 0x5a, 0x02, 0x00, 0x00, 0x03, 0x00, 0x02,
		0x00, 0x00, 0x03, 0x00, 0x3c, 0x10,
	];
	/// As [`SPS_SUB_LAYERS`], but sub-layer 0 signals both its profile and its level.
	pub const SPS_SUB_LAYER_PROFILE_AND_LEVEL: &[u8] = &[
		0x42, 0x01, 0x05, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d,
		0xd0, 0x00, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5a, 0x5d,
		0xa0, 0x02, 0x80, 0x80, 0x2d, 0x16, 0x51, 0x59, 0xa4, 0x93, 0x2b, 0xc0, 0x5a, 0x02, 0x00, 0x00, 0x03, 0x00,
		0x02, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x10,
	];
	/// scuffle-h265's `sps_parse5` test SPS, which carries `scaling_list_data`.
	pub const SPS_SCALING_LIST: &[u8] = &[
		0x42, 0x01, 0x01, 0x24, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9d, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x99, 0xb0,
		0x01, 0xe0, 0x20, 0x02, 0x1c, 0x4d, 0x94, 0xd6, 0xed, 0xbe, 0x41, 0x12, 0x64, 0xeb, 0x25, 0x11, 0x44, 0x1a,
		0x6c, 0x9d, 0x64, 0xa2, 0x29, 0x09, 0x26, 0xba, 0xf5, 0xff, 0xeb, 0xfa, 0xfd, 0x7f, 0xeb, 0xf5, 0x44, 0x51,
		0x04, 0x93, 0x5d, 0x7a, 0xff, 0xf5, 0xfd, 0x7e, 0xbf, 0xf5, 0xfa, 0xc8, 0xa4, 0x92, 0x4d, 0x75, 0xeb, 0xff,
		0xd7, 0xf5, 0xfa, 0xff, 0xd7, 0xea, 0x88, 0xa2, 0x24, 0x93, 0x5d, 0x7a, 0xff, 0xf5, 0xfd, 0x7e, 0xbf, 0xf5,
		0xfa, 0xc8, 0x94, 0x08, 0x53, 0x49, 0x29, 0x24, 0x89, 0x55, 0x12, 0xa5, 0x2a, 0x94, 0xc1, 0x35, 0x01, 0x01,
		0x01, 0x03, 0xb8, 0x40, 0x20, 0x80,
	];
	/// scuffle-h265's `sps_parse_inter_ref_prediction` test SPS: 26 short-term RPSs, most of them
	/// predicted from the one before.
	pub const SPS_INTER_RPS: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
		0x00, 0xa0, 0x0b, 0x08, 0x04, 0x85, 0x96, 0x5e, 0x49, 0x1b, 0x60, 0xd9, 0x78, 0x88, 0x88, 0x8f, 0xe7, 0x9f,
		0xcf, 0xe7, 0xf3, 0xf9, 0xfc, 0xf2, 0xff, 0xff, 0xff, 0xcf, 0xe7, 0xf3, 0xf9, 0xfc, 0xfe, 0x7f, 0x3f, 0x3f,
		0x9f, 0xcf, 0xe7, 0xf3, 0xf9, 0xdb, 0x20,
	];

	/// Every SPS above that parses.
	pub const SPSES: [&[u8]; 11] = [
		SPS,
		MV_SPS,
		SPS_HDR10,
		SPS_PYRAMID,
		SPS_ZERO_COLOUR,
		SPS_NVENC,
		SPS_ANAMORPHIC,
		SPS_SUB_LAYERS,
		SPS_SUB_LAYER_PROFILE_AND_LEVEL,
		SPS_SCALING_LIST,
		SPS_INTER_RPS,
	];
}

/// Every vector parses to its trailing bits, and without its VUI to the same fields before it.
#[test]
fn vectors_parse() {
	for nal in vectors::SPSES {
		let sps = Sps::parse(nal, MAX_BYTES).unwrap();
		let head = Sps::parse_without_vui(nal, MAX_BYTES).unwrap();
		assert_eq!(head.seq_parameter_set_id, sps.seq_parameter_set_id);
		assert_eq!(head.visible_rectangle(), sps.visible_rectangle());
		assert!(!head.vui_parameters_present_flag);
	}
	Vps::parse(vectors::VPS, MAX_BYTES).unwrap();

	let mut parser = Parser::new(MAX_BYTES);
	parser.parse_vps(&Nalu::new(vectors::VPS, MAX_BYTES).unwrap()).unwrap();
	parser.parse_sps(&Nalu::new(vectors::SPS, MAX_BYTES).unwrap()).unwrap();
	let pps = parser.parse_pps(&Nalu::new(vectors::PPS, MAX_BYTES).unwrap()).unwrap();
	assert_eq!(pps.sps.width(), 1280);
}

/// The fields of x265's HDR10 and B-pyramid encodes, nvenc's anamorphic one, and a camera's.
#[test]
fn vectors_read_their_fields() {
	let hdr10 = Sps::parse(vectors::SPS_HDR10, MAX_BYTES).unwrap();
	assert_eq!((hdr10.width(), hdr10.height()), (64, 64));
	assert_eq!(hdr10.bit_depth_luma_minus8, 2);
	assert_eq!(hdr10.profile_tier_level.general.profile_idc, 2);
	let vui = &hdr10.vui_parameters;
	assert_eq!(
		(
			vui.colour_primaries,
			vui.transfer_characteristics,
			vui.matrix_coeffs,
			vui.video_full_range_flag
		),
		(9, 16, 9, false)
	);

	let pyramid = Sps::parse(vectors::SPS_PYRAMID, MAX_BYTES).unwrap();
	assert_eq!(pyramid.max_num_reorder_pics[0], 2);
	let vui = &pyramid.vui_parameters;
	assert_eq!((vui.num_units_in_tick, vui.time_scale), (1, 25));
	assert!(vui.hrd.nal_hrd_parameters_present_flag);
	assert_eq!(vui.hrd.sub_layers.len(), 1);
	assert_eq!(vui.hrd.sub_layers[0].nal.len(), 1);

	let anamorphic = Sps::parse(vectors::SPS_ANAMORPHIC, MAX_BYTES).unwrap();
	let rect = anamorphic.visible_rectangle();
	assert_eq!((rect.max.x - rect.min.x, rect.max.y - rect.min.y), (1440, 1080));
	// Table E.1's 4:3.
	assert_eq!(anamorphic.vui_parameters.aspect_ratio_idc, 14);

	// The camera keeps its VUI despite the zeroed matrix.
	let camera = Sps::parse(vectors::SPS_ZERO_COLOUR, MAX_BYTES).unwrap();
	assert_eq!((camera.width(), camera.height()), (1920, 1088));
	assert_eq!(camera.visible_rectangle().max, Point { x: 1920, y: 1080 });
	assert_eq!(camera.profile_tier_level.general_level_idc, 150);
	assert_eq!(camera.vui_parameters.matrix_coeffs, 0);
	assert!(camera.vui_parameters.timing_info_present_flag);

	let scaling = Sps::parse(vectors::SPS_SCALING_LIST, MAX_BYTES).unwrap();
	assert!(scaling.scaling_list_data_present_flag);
	assert_ne!(scaling.scaling_list, ScalingLists::default());

	let inter = Sps::parse(vectors::SPS_INTER_RPS, MAX_BYTES).unwrap();
	assert_eq!(inter.num_short_term_ref_pic_sets, 26);
	assert!(inter.short_term_ref_pic_set[1].inter_ref_pic_set_prediction_flag);
}

/// A sub-layer that signals both its profile and its level carries `sub_layer_level_idc` once
/// (7.3.3), and the sub-layers' ordering, which the SPS signals only for the highest, is
/// inferred for those below.
#[test]
fn sub_layers() {
	let base = Sps::parse(vectors::SPS, MAX_BYTES).unwrap();
	for nal in [vectors::SPS_SUB_LAYERS, vectors::SPS_SUB_LAYER_PROFILE_AND_LEVEL] {
		let sps = Sps::parse(nal, MAX_BYTES).unwrap();
		assert_eq!(sps.max_sub_layers_minus1, 2);
		let ptl = &sps.profile_tier_level;
		assert_eq!(ptl.general, base.profile_tier_level.general);
		assert!(ptl.sub_layer_profile_present_flag[0]);
		assert_eq!(ptl.sub_layer[0].profile_idc, 1);
		assert_eq!((sps.width(), sps.height()), (base.width(), base.height()));
		assert!(
			sps.max_dec_pic_buffering_minus1[..3]
				.iter()
				.all(|&n| n == sps.max_dec_pic_buffering_minus1[2])
		);
	}
	let ptl = Sps::parse(vectors::SPS_SUB_LAYERS, MAX_BYTES)
		.unwrap()
		.profile_tier_level;
	assert!(!ptl.sub_layer_level_present_flag[0]);
	assert!(ptl.sub_layer_level_present_flag[1]);
	let ptl = Sps::parse(vectors::SPS_SUB_LAYER_PROFILE_AND_LEVEL, MAX_BYTES)
		.unwrap()
		.profile_tier_level;
	assert_eq!(ptl.sub_layer_level_idc[0], 90);
}

/// A layer above the base: its SPS inheriting from the VPS is unsupported, and the parser
/// refuses its parameter sets, whose ids would collide with the base layer's.
#[test]
fn enhancement_layers_are_refused() {
	assert_eq!(
		Sps::parse(vectors::MV_SPS_LAYER1, MAX_BYTES),
		Err(Error::Unsupported("SPS inheriting its profile from the VPS"))
	);
	let mut parser = Parser::new(MAX_BYTES);
	parser
		.parse_sps(&Nalu::new(vectors::MV_SPS, MAX_BYTES).unwrap())
		.unwrap();
	for nal in [vectors::MV_SPS_LAYER1, vectors::MV_PPS_LAYER1] {
		let nalu = Nalu::new(nal, MAX_BYTES).unwrap();
		assert_eq!(nalu.header.nuh_layer_id, 1);
		assert!(parser.parse_sps(&nalu).is_err());
		assert!(parser.parse_pps(&nalu).is_err());
	}
}

/// Every truncation of every vector is refused.
#[test]
fn truncations_are_refused() {
	for nal in vectors::SPSES {
		// The last byte holds the stop bit, so any shorter NAL unit lacks it.
		for len in 0..nal.len() - 1 {
			assert!(Sps::parse(&nal[..len], MAX_BYTES).is_err(), "{len} of {}", nal.len());
		}
	}
	for len in 0..vectors::VPS.len() - 1 {
		assert!(Vps::parse(&vectors::VPS[..len], MAX_BYTES).is_err());
	}
	// TemporalId 1, which a parameter set never has.
	let mut nal = vectors::SPS.to_vec();
	nal[1] = 0x02;
	assert!(Sps::parse(&nal, MAX_BYTES).is_err());
	assert_eq!(Sps::parse(vectors::PPS, MAX_BYTES), Err(Error::NalType(NaluType::Pps)));
	assert_eq!(Vps::parse(vectors::SPS, MAX_BYTES), Err(Error::NalType(NaluType::Sps)));
}

/// A syntax element of a synthetic SPS RBSP.
#[derive(Clone, Copy)]
enum Field {
	/// `u(n)`: the low `n` bits of the value.
	U(u32, u64),
	Ue(u32),
	/// An exp-Golomb code with 64 leading zeros, past the 32 that 9.2 allows.
	Ue64,
}
use Field::*;

/// A Main 4:2:0 64x64 SPS through `sps_max_latency_increase_plus1`.
const HEAD: &[Field] = &[
	U(4, 0),                 // sps_video_parameter_set_id
	U(3, 0),                 // sps_max_sub_layers_minus1
	U(1, 1),                 // sps_temporal_id_nesting_flag
	U(8, 1),                 // general_profile_space, tier and profile_idc: Main
	U(32, 0x6000_0000),      // general_profile_compatibility_flags
	U(48, 0x9000_0000_0000), // progressive and frame-only, then the reserved bits
	U(8, 93),                // general_level_idc
	Ue(0),                   // sps_seq_parameter_set_id
	Ue(1),                   // chroma_format_idc
	Ue(64),                  // pic_width_in_luma_samples
	Ue(64),                  // pic_height_in_luma_samples
	U(1, 0),                 // conformance_window_flag
	Ue(0),                   // bit_depth_luma_minus8
	Ue(0),                   // bit_depth_chroma_minus8
	Ue(0),                   // log2_max_pic_order_cnt_lsb_minus4
	U(1, 1),                 // sps_sub_layer_ordering_info_present_flag
	Ue(4),                   // sps_max_dec_pic_buffering_minus1
	Ue(0),                   // sps_max_num_reorder_pics
	Ue(0),                   // sps_max_latency_increase_plus1
];

/// 8x8 coding blocks in 16x16 CTBs, 4x4 to 16x16 transform blocks.
const BLOCKS: &[Field] = &[Ue(0), Ue(1), Ue(0), Ue(2), Ue(0), Ue(0)];

/// The RBSP ends: no PCM, RPS, long-term pictures, VUI or extension.
const END: &[Field] = &[U(2, 0), U(1, 0), Ue(0), U(1, 0), U(2, 0), U(1, 0), U(1, 0)];

/// An SPS NAL unit holding `fields`, with its trailing bits and emulation prevention.
fn synthetic(fields: &[&[Field]]) -> Vec<u8> {
	let mut bits = Vec::new();
	let mut push = |n: u32, value: u64| bits.extend((0..n).rev().map(|bit| value >> bit & 1 == 1));
	for field in fields.iter().copied().flatten() {
		match *field {
			U(n, value) => push(n, value),
			Ue(value) => {
				let code = u64::from(value) + 1;
				let len = 64 - code.leading_zeros();
				push(len - 1, 0);
				push(len, code);
			}
			Ue64 => {
				push(64, 0);
				push(1, 1);
				push(64, 0);
			}
		}
	}
	// rbsp_trailing_bits: the stop bit, then zeros to the byte.
	bits.push(true);
	bits.resize(bits.len().next_multiple_of(8), false);
	let rbsp: Vec<u8> = bits
		.chunks(8)
		.map(|byte| byte.iter().fold(0, |out, &bit| out << 1 | u8::from(bit)))
		.collect();
	let mut nal = vec![0x42, 0x01];
	kodecs_h264::escape(&rbsp, &mut nal);
	nal
}

/// Every branch the vectors leave out: PCM, long-term pictures, a VUI with sub-picture HRD
/// parameters, and every extension.
#[test]
fn synthetic_reads_every_branch() {
	Sps::parse(&synthetic(&[HEAD, BLOCKS, &[U(1, 0)], END]), MAX_BYTES).unwrap();

	let vui_and_extensions: [&[Field]; 10] = [
		// vui_parameters_present_flag, an extended SAR, overscan, video signal type.
		&[U(1, 1), U(1, 1), U(8, 255), U(16, 4), U(16, 3), U(1, 1), U(1, 0)],
		&[U(1, 1), U(3, 5), U(1, 0), U(1, 1), U(24, 0x01_01_01)],
		// Chroma location, three flags, a default display window.
		&[U(1, 1), Ue(0), Ue(0), U(3, 0), U(1, 1), Ue(1), Ue(1), Ue(1), Ue(1)],
		// Timing with POC proportional to it, then NAL and VCL HRD parameters.
		&[
			U(1, 1),
			U(32, 1001),
			U(32, 60000),
			U(1, 1),
			Ue(1),
			U(1, 1),
			U(1, 1),
			U(1, 1),
		],
		&[U(1, 1), U(19, 0), U(4, 1), U(4, 2), U(4, 0), U(15, 0x5ef7)],
		// One sub-layer without a fixed picture rate, two CPBs, then the NAL and VCL schedules.
		&[U(1, 0), U(1, 0), U(1, 0), Ue(1)],
		&[
			Ue(10),
			Ue(20),
			Ue(1),
			Ue(1),
			U(1, 0),
			Ue(11),
			Ue(19),
			Ue(1),
			Ue(1),
			U(1, 0),
		],
		&[
			Ue(12),
			Ue(18),
			Ue(1),
			Ue(1),
			U(1, 0),
			Ue(13),
			Ue(17),
			Ue(1),
			Ue(1),
			U(1, 0),
		],
		// Bitstream restriction.
		&[U(1, 1), U(3, 0), Ue(0), Ue(0), Ue(0), Ue(0), Ue(0)],
		// Every extension: range, multilayer, 3D (d = 0, then d = 1), then SCC with two palette
		// initializers.
		&[
			U(1, 1),
			U(4, 0xf),
			U(4, 0),
			U(9, 0),
			U(1, 0),
			U(2, 0),
			Ue(0),
			U(4, 0),
			U(3, 0),
			Ue(1),
			U(5, 0),
			U(1, 0),
			U(1, 1),
			Ue(4),
			Ue(2),
			U(1, 1),
			Ue(1),
			U(48, 0x0102_0304_0506),
			U(3, 0),
		],
	];
	let mut fields = vec![
		HEAD,
		BLOCKS,
		&[U(1, 0), U(2, 0)], // scaling_list_enabled_flag, amp and sao
		// pcm_enabled_flag, its sample bit depths, 8x8 to 16x16 blocks, loop filter flag.
		&[U(1, 1), U(4, 7), U(4, 7), Ue(0), Ue(1), U(1, 0)],
		// Two short-term RPSs: {-1, +1}, then the second predicted from it with deltaRps -1.
		&[Ue(2), Ue(1), Ue(1), Ue(0), U(1, 1), Ue(0), U(1, 1)],
		&[U(1, 1), U(1, 1), Ue(0), U(1, 1), U(1, 1), U(1, 1)],
		// Two long-term pictures, then sps_temporal_mvp and strong_intra_smoothing.
		&[U(1, 1), Ue(2), U(4, 3), U(1, 1), U(4, 5), U(1, 0), U(2, 0)],
	];
	fields.extend(vui_and_extensions);
	let sps = Sps::parse(&synthetic(&fields), MAX_BYTES).unwrap();

	assert!(sps.pcm_enabled_flag);
	assert_eq!(sps.num_long_term_ref_pics_sps, 2);
	assert_eq!(sps.lt_ref_pic_poc_lsb_sps[..2], [3, 5]);
	assert_eq!(sps.used_by_curr_pic_lt_sps_flag[..2], [true, false]);
	let predicted = &sps.short_term_ref_pic_set[1];
	// The set before is {-1, +1}; shifted by -1, +1 lands on the picture itself and drops out.
	assert_eq!((predicted.num_negative_pics, predicted.num_positive_pics), (2, 0));
	assert_eq!(predicted.delta_poc_s0[..2], [-1, -2]);
}

/// A conformance window that crops away the whole picture, or past it, is refused.
#[test]
fn empty_conformance_window_is_refused() {
	// The 64x64 4:2:0 picture's offsets count pairs of luma samples.
	let window = |offsets: [u32; 4]| {
		let mut head = HEAD.to_vec();
		head.splice(11..12, [U(1, 1)].into_iter().chain(offsets.map(Ue)));
		synthetic(&[&head, BLOCKS, &[U(1, 0)], END])
	};
	let rect = Sps::parse(&window([1, 2, 3, 4]), MAX_BYTES)
		.unwrap()
		.visible_rectangle();
	assert_eq!((rect.min, rect.max), (Point { x: 2, y: 6 }, Point { x: 60, y: 56 }));
	for offsets in [[0, 32, 0, 0], [16, 17, 0, 0], [0, 0, 32, 0], [0, 0, 0, u32::MAX - 1]] {
		assert!(
			Sps::parse_without_vui(&window(offsets), MAX_BYTES).is_err(),
			"{offsets:?}"
		);
	}
}

/// A picture larger than its level's `MaxLumaPs` is refused (A.4.1), at Level 6.2's limit when
/// Table A.8 lacks the level, and at none for Level 8.5.
#[test]
fn over_level_pictures_are_refused() {
	let sps = |level: u64, width: u32, height: u32| {
		let mut head = HEAD.to_vec();
		head[6] = U(8, level);
		head[9] = Ue(width);
		head[10] = Ue(height);
		Sps::parse(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END]), MAX_BYTES)
	};
	// Level 3.1: MaxLumaPs 983,040.
	assert!(sps(93, 1280, 768).is_ok());
	assert_eq!(sps(93, 1280, 776), Err(Error::Level));
	// Sides are left to decoders, as kodecs-h264 leaves them.
	assert!(sps(93, 4096, 128).is_ok());
	// A level Table A.8 lacks takes Level 6.2's.
	assert!(sps(240, 8192, 4320).is_ok());
	assert_eq!(sps(240, 8192, 4360), Err(Error::Level));
	// Level 8.5 has no limit.
	assert!(sps(255, 8192, 8192).is_ok());
}

/// With nonzero `sps_extension_4bits`, the extension data runs to the stop bit, which must be
/// there.
#[test]
fn extension_data_needs_a_stop_bit() {
	let mut fields = vec![HEAD, BLOCKS, &[U(1, 0)], &END[..END.len() - 1]];
	fields.push(&[U(1, 1), U(4, 0), U(4, 1), U(7, 0x55)]);
	Sps::parse(&synthetic(&fields), MAX_BYTES).unwrap();

	// Zero sps_extension_data_flag bits pad the stop bit to the start of the last byte.
	let nal = (0..8)
		.map(|padding| {
			synthetic(&[
				HEAD,
				BLOCKS,
				&[U(1, 0)],
				&END[..END.len() - 1],
				&[U(1, 1), U(4, 0), U(4, 1), U(padding, 0)],
			])
		})
		.find(|nal| nal.last() == Some(&0x80))
		.unwrap();
	Sps::parse(&nal, MAX_BYTES).unwrap();

	// Zero the stop bit, or drop its byte.
	let mut zeroed = nal.clone();
	*zeroed.last_mut().unwrap() = 0;
	for nal in [&zeroed[..], &nal[..nal.len() - 1]] {
		assert!(Sps::parse(nal, MAX_BYTES).is_err());
	}
}

/// After the stop bit, only zeros may follow; extension data must still be valid RBSP.
#[test]
fn data_after_the_stop_bit_is_refused() {
	let mut nal = synthetic(&[HEAD, BLOCKS, &[U(1, 0)], END]);
	nal.push(0x80);
	assert!(Sps::parse(&nal, MAX_BYTES).is_err());
	// The trailing bits are checked with or without the VUI.
	assert!(Sps::parse_without_vui(&nal, MAX_BYTES).is_err());

	let data = [U(32, 0x5555_5555)].repeat(40);
	let mut nal = synthetic(&[
		HEAD,
		BLOCKS,
		&[U(1, 0)],
		&END[..END.len() - 1],
		&[U(1, 1), U(4, 0), U(4, 1)],
		&data,
	]);
	Sps::parse(&nal, MAX_BYTES).unwrap();
	// A start code inside the extension data, which emulation prevention forbids.
	let stop = nal.pop().unwrap();
	nal.extend([0x00, 0x00, 0x01, stop]);
	assert!(Sps::parse(&nal, MAX_BYTES).is_err());
}

/// Each value is out of the spec's range, and most would size a loop, an array, or a shift.
#[test]
fn out_of_range_fields_are_refused() {
	// A 32x32 transform block in an 8x8 CTB.
	assert!(
		Sps::parse(
			&synthetic(&[HEAD, &[Ue(0), Ue(0), Ue(3), Ue(0), Ue(0), Ue(0), U(1, 0)], END]),
			MAX_BYTES
		)
		.is_err()
	);

	// An 8x8 scaling list predicted from the matrix before the first.
	let size_0 = [U(1, 0), Ue(0)].repeat(6);
	let lists = synthetic(&[HEAD, BLOCKS, &[U(1, 1), U(1, 1)], &size_0, &[U(1, 0), Ue(1)], END]);
	assert!(Sps::parse(&lists, MAX_BYTES).is_err());

	// 64 leading zeros, past the 32 that 9.2 allows.
	let mut head = HEAD.to_vec();
	head[14] = Ue64; // log2_max_pic_order_cnt_lsb_minus4
	assert!(Sps::parse(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END]), MAX_BYTES).is_err());

	// A decoded picture buffer past MaxDpbSize, with as deep a reorder.
	let mut head = HEAD.to_vec();
	head[16] = Ue(16); // sps_max_dec_pic_buffering_minus1
	head[17] = Ue(16); // sps_max_num_reorder_pics
	assert!(Sps::parse(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END]), MAX_BYTES).is_err());

	// More pictures reordered than buffered.
	let mut head = HEAD.to_vec();
	head[17] = Ue(5); // sps_max_num_reorder_pics
	assert!(Sps::parse(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END]), MAX_BYTES).is_err());

	// A palette of 2^32 - 2 entries.
	let end = &END[..END.len() - 1];
	let scc = [
		U(1, 1),
		U(4, 1),
		U(4, 0),
		U(1, 0),
		U(1, 1),
		Ue(u32::MAX - 1),
		Ue(0),
		U(1, 1),
	];
	let palette = synthetic(&[HEAD, BLOCKS, &[U(1, 0)], end, &scc, &[Ue(u32::MAX - 2)]]);
	assert!(Sps::parse(&palette, MAX_BYTES).is_err());

	// A VUI tick of zero, which a frame rate would divide by.
	let end = &END[..END.len() - 2];
	let vui = [
		U(1, 1),
		U(1, 0),
		U(1, 0),
		U(1, 0),
		U(1, 0),
		U(3, 0),
		U(1, 0),
		U(1, 1),
		U(32, 0),
		U(32, 25),
	];
	let tick = synthetic(&[HEAD, BLOCKS, &[U(1, 0)], end, &vui, &[U(2, 0), U(1, 0), U(1, 0)]]);
	assert!(Sps::parse(&tick, MAX_BYTES).is_err());
	// Without the VUI its values go unchecked and unkept, but a truncated SPS is still refused.
	let head = Sps::parse_without_vui(&tick, MAX_BYTES).unwrap();
	assert!(!head.vui_parameters_present_flag);
	assert_eq!(head.vui_parameters, Vui::default());
	assert!(Sps::parse_without_vui(&tick[..tick.len() - 2], MAX_BYTES).is_err());

	// Seven sub-layers, past the six that profile_tier_level carries.
	let mut head = HEAD.to_vec();
	head[1] = U(3, 7);
	assert!(Sps::parse(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END]), MAX_BYTES).is_err());
}

/// The stream's parameter sets and slices, in order.
fn units(name: &str) -> Vec<Nalu<'static>> {
	let data: &'static [u8] = fixture(name).leak();
	let mut cursor = Cursor::new(data);
	std::iter::from_fn(|| Nalu::next(&mut cursor, MAX_BYTES).ok()).collect()
}

/// Feeds `units` to `parser`, returning the slice headers.
fn slices(parser: &mut Parser, units: &[Nalu<'static>]) -> Vec<SliceHeader> {
	let mut headers = Vec::new();
	for nalu in units {
		match nalu.header.type_ {
			NaluType::Vps => drop(parser.parse_vps(nalu).unwrap()),
			NaluType::Sps => drop(parser.parse_sps(nalu).unwrap()),
			NaluType::Pps => drop(parser.parse_pps(nalu).unwrap()),
			kind if kind.is_slice() => headers.push(parser.parse_slice_header(nalu.clone()).unwrap().header),
			_ => {}
		}
	}
	headers
}

/// The fields each fixture exercises: weighted prediction, wavefront entry points, scaling
/// lists, 4:4:4 and 10-bit chroma, HRD, and lossless coding.
#[test]
fn fixtures_read_their_fields() {
	let mut parser = Parser::new(MAX_BYTES);
	let headers = slices(&mut parser, &units("main_64x64_weightp_8f.h265"));
	let pps = parser.get_pps(0).unwrap();
	assert!(pps.weighted_pred_flag);
	let weighted = headers.iter().filter(|header| header.type_.is_p()).collect::<Vec<_>>();
	assert!(!weighted.is_empty());
	assert!(
		weighted
			.iter()
			.any(|header| header.pred_weight_table.luma_weight_l0_flag.iter().any(|&flag| flag))
	);

	let mut parser = Parser::new(MAX_BYTES);
	let headers = slices(&mut parser, &units("main_200x130_wpp_slices_5f.h265"));
	let pps = parser.get_pps(0).unwrap();
	assert!(pps.entropy_coding_sync_enabled_flag);
	// Two slices a picture, the second starting a row of 32x32 CTBs down the 200x136 picture.
	assert_eq!(pps.sps.pic_width_in_ctbs_y, 7);
	assert!(headers.iter().any(|header| header.segment_address == 14));
	assert!(
		headers
			.iter()
			.all(|header| header.num_entry_point_offsets as usize == header.entry_point_offset_minus1.len())
	);
	assert!(headers.iter().any(|header| header.num_entry_point_offsets > 0));
	assert!(pps.sps.vui_parameters.hrd.nal_hrd_parameters_present_flag);

	let mut parser = Parser::new(MAX_BYTES);
	slices(&mut parser, &units("main444_64x64_scaling_5f.h265"));
	let sps = parser.get_sps(0).unwrap();
	assert_eq!(sps.chroma_format_idc, 3);
	assert!(sps.scaling_list_enabled_flag);
	// x265's default lists are Table 7-6's, which the SPS infers rather than signals.
	assert!(!sps.scaling_list_data_present_flag);
	assert_eq!(sps.scaling_list, ScalingLists::default());
	// Table E.1's 4:3.
	assert_eq!(sps.vui_parameters.aspect_ratio_idc, 14);

	let mut parser = Parser::new(MAX_BYTES);
	slices(&mut parser, &units("main10_64x64_hdr10_5f.h265"));
	let sps = parser.get_sps(0).unwrap();
	assert_eq!((sps.bit_depth_luma_minus8, sps.bit_depth_chroma_minus8), (2, 2));
	assert!(sps.vui_parameters.video_full_range_flag);
	assert_eq!(parser.get_pps(0).unwrap().qp_bd_offset_y, 12);

	let mut parser = Parser::new(MAX_BYTES);
	slices(&mut parser, &units("main_32x32_lossless_2f.h265"));
	assert!(parser.get_pps(0).unwrap().transquant_bypass_enabled_flag);

	// Each B slice of x265's B-frame encode predicts from both lists.
	let mut parser = Parser::new(MAX_BYTES);
	let headers = slices(&mut parser, &units("main_64x64_bframes_10f.h265"));
	assert!(
		headers
			.iter()
			.filter(|header| header.type_.is_b())
			.all(|header| header.num_pic_total_curr >= 2)
	);
	assert!(parser.get_vps(0).is_some());
}

/// A slice or PPS naming a parameter set the parser lacks is refused, and a changed SPS reads
/// the PPSes parsed against the old one again.
#[test]
fn parameter_sets_bind() {
	let units = units("main_64x64_bframes_10f.h265");
	let find = |kind: NaluType| units.iter().find(|nalu| nalu.header.type_ == kind).unwrap();
	let (sps, pps, idr) = (find(NaluType::Sps), find(NaluType::Pps), find(NaluType::IdrNLp));

	let mut parser = Parser::new(MAX_BYTES);
	assert_eq!(parser.parse_pps(pps).unwrap_err(), Error::MissingSps(0));
	assert_eq!(
		parser.parse_slice_header(idr.clone()).unwrap_err(),
		Error::MissingPps(0)
	);
	assert_eq!(
		parser.parse_slice_header(sps.clone()).unwrap_err(),
		Error::NalType(NaluType::Sps)
	);

	parser.parse_sps(sps).unwrap();
	let first = Arc::clone(parser.parse_pps(pps).unwrap());
	parser.parse_slice_header(idr.clone()).unwrap();
	// The same SPS again keeps the PPS.
	parser.parse_sps(sps).unwrap();
	parser.parse_slice_header(idr.clone()).unwrap();
	assert!(Arc::ptr_eq(parser.get_pps(0).unwrap(), &first));

	// A different SPS of the same id rebinds it.
	parser.parse_sps(&Nalu::new(vectors::SPS, MAX_BYTES).unwrap()).unwrap();
	// The 64x64 picture's header happens to read against the 1280x720 SPS too.
	parser.parse_slice_header(idr.clone()).unwrap();
	let rebound = parser.get_pps(0).unwrap();
	assert!(!Arc::ptr_eq(rebound, &first));
	assert_eq!(rebound.sps.width(), 1280);
}

/// A forbidden byte sequence (7.4.1) after a parameter set's id still removes the stored set of
/// that id, and one in a slice's data leaves its header readable.
#[test]
fn damage_after_the_syntax_it_needs() {
	let units = units("main_64x64_bframes_10f.h265");
	let find = |kind: NaluType| units.iter().find(|nalu| nalu.header.type_ == kind).unwrap();
	let (sps, pps, idr) = (find(NaluType::Sps), find(NaluType::Pps), find(NaluType::IdrNLp));
	let damaged = |nalu: &Nalu| [nalu.as_ref(), &[0, 0, 0, 0xff]].concat();

	let mut parser = Parser::new(MAX_BYTES);
	parser.parse_sps(sps).unwrap();
	parser.parse_pps(pps).unwrap();
	let header = parser.parse_slice_header(idr.clone()).unwrap().header;
	let slice = damaged(idr);
	assert_eq!(
		parser
			.parse_slice_header(Nalu::new(&slice, MAX_BYTES).unwrap())
			.unwrap()
			.header,
		header
	);

	let bad_pps = damaged(pps);
	assert!(parser.parse_pps(&Nalu::new(&bad_pps, MAX_BYTES).unwrap()).is_err());
	assert!(parser.get_pps(0).is_none());
	let bad_sps = damaged(sps);
	assert!(parser.parse_sps(&Nalu::new(&bad_sps, MAX_BYTES).unwrap()).is_err());
	assert!(parser.get_sps(0).is_none());
}

/// A slice header must end where its slice data begins: dropping the data, or truncating the
/// header, is refused.
#[test]
fn truncated_slices_are_refused() {
	let units = units("main_64x64_bframes_10f.h265");
	let mut parser = Parser::new(MAX_BYTES);
	for nalu in &units {
		match nalu.header.type_ {
			NaluType::Sps => drop(parser.parse_sps(nalu).unwrap()),
			NaluType::Pps => drop(parser.parse_pps(nalu).unwrap()),
			kind if kind.is_slice() => {
				let header = parser.parse_slice_header(nalu.clone()).unwrap().header;
				let header_bytes =
					(header.header_bit_size as usize).div_ceil(8) + header.n_emulation_prevention_bytes as usize;
				for len in 0..=header_bytes {
					let short = Nalu::new(&nalu.as_ref()[..len], MAX_BYTES);
					assert!(short.and_then(|nalu| parser.parse_slice_header(nalu)).is_err());
				}
			}
			_ => {}
		}
	}
}

/// A dependent slice segment takes the fields of the independent one before it.
#[test]
fn dependent_segments_inherit() {
	let units = units("main_64x64_bframes_10f.h265");
	let mut parser = Parser::new(MAX_BYTES);
	let headers = slices(&mut parser, &units);
	let independent = headers.iter().find(|header| header.type_.is_b()).unwrap().clone();
	let idr = units.iter().find(|nalu| nalu.header.type_ == NaluType::IdrNLp).unwrap();
	let mut slice = parser.parse_slice_header(idr.clone()).unwrap();
	assert!(slice.replace_header(independent.clone()).is_err());

	slice.header.dependent_slice_segment_flag = true;
	slice.header.segment_address = 3;
	slice.replace_header(independent.clone()).unwrap();
	assert_eq!(slice.header.type_, independent.type_);
	assert_eq!(slice.header.segment_address, 3);
	assert_eq!(slice.header.pic_order_cnt_lsb, independent.pic_order_cnt_lsb);
}

/// `MaxDpbSize` (A-2) shrinks as the picture fills the level's `MaxLumaPs`, from one more
/// picture when the current one is a reference, whatever the profile signalled.
#[test]
fn max_dpb_size_follows_the_level() {
	let units = units("main_64x64_bframes_10f.h265");
	let nalu = units.iter().find(|nalu| nalu.header.type_ == NaluType::Sps).unwrap();
	let mut sps = Sps::parse(nalu.as_ref(), MAX_BYTES).unwrap();
	sps.profile_tier_level.general_level_idc = 30;
	for (size, max) in [(9_216, 16), (18_432, 12), (27_648, 8), (36_864, 6)] {
		sps.pic_size_in_samples_y = size;
		assert_eq!(sps.max_dpb_size(), max, "{size}");
	}
	sps.profile_tier_level.general.profile_idc = 0;
	assert_eq!(sps.max_dpb_size(), 6);
	// A screen content coding profile allows the current picture as a reference, set or not.
	for idc in [9, 11] {
		sps.profile_tier_level.general.profile_idc = idc;
		assert_eq!(sps.max_dpb_size(), 7, "{idc}");
	}
	sps.profile_tier_level.general.profile_idc = 0;
	sps.profile_tier_level.general.profile_compatibility_flag[9] = true;
	assert_eq!(sps.max_dpb_size(), 7);
	sps.profile_tier_level.general.profile_compatibility_flag[9] = false;
	sps.scc_extension.curr_pic_ref_enabled_flag = true;
	assert_eq!(sps.max_dpb_size(), 7);
}

/// A PPS without scaling list data uses its SPS's lists (7.4.3.3.1), not the defaults.
#[test]
fn a_pps_without_scaling_lists_takes_the_sps_lists() {
	let mut parser = Parser::new(MAX_BYTES);
	let sps = parser
		.parse_sps(&Nalu::new(vectors::SPS_SCALING_LIST, MAX_BYTES).unwrap())
		.unwrap()
		.clone();
	assert!(sps.scaling_list_data_present_flag);
	assert_ne!(sps.scaling_list, ScalingLists::default());
	// poc-hevc.ts's PPS, which carries no scaling list data, for SPS and PPS id 0.
	let pps = parser
		.parse_pps(&Nalu::new(&[0x44, 0x01, 0xc1, 0x73, 0xd0, 0x89], MAX_BYTES).unwrap())
		.unwrap();
	assert!(!pps.scaling_list_data_present_flag);
	assert_eq!(pps.scaling_list, sps.scaling_list);
}
