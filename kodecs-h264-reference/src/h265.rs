//! The `h265_differential` fuzz target's body: kodecs-h265's parameter set and slice segment
//! header parsing against FFmpeg's HEVC parsing.
//!
//! libavcodec keeps its HEVC parameter set parsing private, so this reads it through the
//! public `hevc` parser (`av_parser_init`), which runs it and reports what a slice segment's
//! header and the VPS, SPS, and PPS it activates say of its picture: the coded and cropped
//! size, chroma format and bit depth, profile, level, frame rate, whether it is a random access
//! point, its slice type, and its picture order count.
//!
//! Every input runs through kodecs-h265 whole, which must not panic. kodecs-h265 may refuse a
//! unit FFmpeg accepts, as it checks constraints FFmpeg skips, such as trailing bits, level
//! limits, and VUI values. Where both accept an independent slice segment, the values they
//! derive must match, except where FFmpeg departs from the specification:
//!
//! - It crops by the VUI's default display window too, which is no part of decoding (E.3.1), so
//!   the cropped size is compared only for an SPS without one.
//! - It rounds a frame rate whose reduced terms pass 2^30, which is then not compared.
//! - It guesses past syntax it finds broken, such as some encoders' VUI layouts or a
//!   `general_profile_idc` of 0, logging a warning; a comparison during which it logs a
//!   warning or an error is skipped.
//!
//! Each comparison opens a fresh FFmpeg parser and gives it only the VPS, SPS, and PPS
//! kodecs-h265 holds active for the slice, so the two never read it against different
//! parameter sets: FFmpeg keeps a parameter set when it refuses a replacement, where
//! kodecs-h265 drops it, and FFmpeg drops the PPSes of a replaced SPS, where kodecs-h265 reads
//! them again.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_void};
use std::io::Cursor;
use std::ptr;
use std::sync::Once;

use ffmpeg_next::ffi;
use kodecs_h265::{Nalu, NaluType, Parser, SliceHeader, SliceType, Sps, Vps};

/// The byte budget: larger than any NAL unit a fuzz input holds.
const MAX_BYTES: usize = 1 << 24;

/// What a slice segment and the parameter sets it activates say of its picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Picture {
	/// `pic_width_in_luma_samples` and `pic_height_in_luma_samples`.
	coded: (i64, i64),
	/// The size inside the conformance window.
	cropped: (i64, i64),
	/// `ChromaArrayType` and the luma bit depth, or `None` for a format FFmpeg names that no
	/// SPS can.
	format: Option<(u8, i64)>,
	/// `general_profile_idc`.
	profile_idc: i64,
	/// `general_level_idc`.
	level_idc: i64,
	/// Frames per second as a reduced fraction, from the VPS's timing or else the VUI's, or
	/// `None` without both terms positive.
	frame_rate: Option<(i64, i64)>,
	/// Whether the slice is of an intra random access point picture.
	irap: bool,
	/// `slice_type`, or `None` for a picture type FFmpeg names that no slice can have.
	slice_type: Option<SliceType>,
	/// `slice_pic_order_cnt_lsb`.
	poc_lsb: i64,
}

/// Parses `data` with kodecs-h265, comparing each independent slice segment it accepts with
/// FFmpeg's reading of the same segment and parameter sets, and panicking where both accept it
/// and the values they derive differ. Returns how many segments it compared.
pub fn differential(data: &[u8]) -> usize {
	let mut parser = Parser::new(MAX_BYTES);
	// The bytes of the last VPS, SPS, and PPS kodecs-h265 accepted of each id, which are the
	// ones it holds active, if it holds one of that id.
	let mut vpses = BTreeMap::new();
	let mut spses = BTreeMap::new();
	let mut ppses = BTreeMap::new();
	let mut compared = 0;
	let mut cursor = Cursor::new(data);
	while let Ok(nalu) = Nalu::next(&mut cursor, MAX_BYTES) {
		match nalu.header.type_ {
			NaluType::Vps => {
				if let Ok(vps) = parser.parse_vps(&nalu) {
					vpses.insert(vps.video_parameter_set_id, nalu.as_ref().to_vec());
				}
			}
			NaluType::Sps => {
				if let Ok(sps) = parser.parse_sps(&nalu) {
					spses.insert(sps.seq_parameter_set_id, nalu.as_ref().to_vec());
				}
			}
			NaluType::Pps => {
				if let Ok(pps) = parser.parse_pps(&nalu) {
					ppses.insert(pps.pic_parameter_set_id, nalu.as_ref().to_vec());
				}
			}
			kind if kind.is_slice() => {
				let Ok(slice) = parser.parse_slice_header(nalu.clone()) else {
					continue;
				};
				// FFmpeg's parser reads no further into a dependent segment than its address.
				if slice.header.dependent_slice_segment_flag {
					continue;
				}
				let pps_id = slice.header.pic_parameter_set_id;
				let pps = parser.get_pps(pps_id).expect("a slice's PPS is active");
				let sps = &pps.sps;
				// kodecs-h265 reads a slice without its VPS, which FFmpeg requires.
				let Some(vps) = parser.get_vps(sps.video_parameter_set_id) else {
					continue;
				};
				let units = [
					&vpses[&sps.video_parameter_set_id],
					&spses[&sps.seq_parameter_set_id],
					&ppses[&pps_id],
					nalu.as_ref(),
				];
				let Some(reference) = ffmpeg(&units) else {
					continue;
				};
				let (mut expected, exact_frame_rate) = expected(vps, sps, kind.is_irap(), &slice.header);
				let max_poc_lsb = 1 << (u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4);
				let observed = reference.picture(max_poc_lsb);
				if sps.vui_parameters.default_display_window_flag {
					expected.cropped = observed.cropped;
				}
				if !exact_frame_rate {
					expected.frame_rate = observed.frame_rate;
				}
				assert_eq!(
					expected, observed,
					"kodecs-h265 (left) and FFmpeg (right) differ on slice segment {compared}"
				);
				compared += 1;
			}
			_ => {}
		}
	}
	compared
}

/// What kodecs-h265 derives of the picture an independent slice segment opens, and whether
/// FFmpeg's frame rate is exact.
fn expected(vps: &Vps, sps: &Sps, irap: bool, header: &SliceHeader) -> (Picture, bool) {
	let window = sps.visible_rectangle();
	let vui = &sps.vui_parameters;
	let (num_units_in_tick, time_scale) = if vps.timing_info_present_flag {
		(vps.num_units_in_tick, vps.time_scale)
	} else if vui.timing_info_present_flag {
		(vui.num_units_in_tick, vui.time_scale)
	} else {
		(0, 0)
	};
	// FFmpeg takes the terms as `int`, setting no frame rate unless both are positive, and
	// reduces the fraction, rounding it where a reduced term passes 2^30.
	let (num, den) = (i64::from(time_scale), i64::from(num_units_in_tick));
	let positive = |term: i64| (1..=i64::from(c_int::MAX)).contains(&term);
	let frame_rate = (positive(num) && positive(den)).then(|| {
		let gcd = gcd(num, den);
		(num / gcd, den / gcd)
	});
	let exact = frame_rate.is_none_or(|(num, den)| num <= 1 << 30 && den <= 1 << 30);
	let picture = Picture {
		coded: (sps.width().into(), sps.height().into()),
		cropped: (
			i64::from(window.max.x) - i64::from(window.min.x),
			i64::from(window.max.y) - i64::from(window.min.y),
		),
		format: Some((sps.chroma_array_type, i64::from(sps.bit_depth_luma_minus8) + 8)),
		profile_idc: sps.profile_tier_level.general.profile_idc.into(),
		level_idc: sps.profile_tier_level.general_level_idc.into(),
		frame_rate,
		irap,
		slice_type: Some(header.type_),
		poc_lsb: header.pic_order_cnt_lsb.into(),
	};
	(picture, exact)
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
	while b != 0 {
		(a, b) = (b, a % b);
	}
	a
}

/// The fields FFmpeg's `hevc` parser sets from a slice segment's header and its parameter sets.
struct Reference {
	coded: (c_int, c_int),
	cropped: (c_int, c_int),
	format: c_int,
	profile: c_int,
	level: c_int,
	frame_rate: (c_int, c_int),
	key_frame: c_int,
	pict_type: c_int,
	poc: c_int,
}

impl Reference {
	/// The picture as FFmpeg derives it, its picture order count taken modulo `max_poc_lsb`.
	fn picture(&self, max_poc_lsb: i64) -> Picture {
		let (num, den) = self.frame_rate;
		Picture {
			coded: (self.coded.0.into(), self.coded.1.into()),
			cropped: (self.cropped.0.into(), self.cropped.1.into()),
			format: format(self.format),
			profile_idc: self.profile.into(),
			level_idc: self.level.into(),
			frame_rate: (num > 0 && den > 0).then(|| (num.into(), den.into())),
			irap: self.key_frame == 1,
			slice_type: match self.pict_type {
				t if t == ffi::AVPictureType::AV_PICTURE_TYPE_B as c_int => Some(SliceType::B),
				t if t == ffi::AVPictureType::AV_PICTURE_TYPE_P as c_int => Some(SliceType::P),
				t if t == ffi::AVPictureType::AV_PICTURE_TYPE_I as c_int => Some(SliceType::I),
				_ => None,
			},
			// A fresh parser derives the count from a previous one of 0, so its least
			// significant bits are the slice's.
			poc_lsb: i64::from(self.poc).rem_euclid(max_poc_lsb),
		}
	}
}

/// The `ChromaArrayType` and bit depth of FFmpeg's pixel format `format`, found by walking
/// every descriptor, as an out-of-range `int` cannot be cast to `AVPixelFormat`.
fn format(format: c_int) -> Option<(u8, i64)> {
	let mut desc = ptr::null();
	loop {
		// SAFETY: `desc` is null or a descriptor the previous call returned, which FFmpeg
		// keeps in a static table.
		desc = unsafe { ffi::av_pix_fmt_desc_next(desc) };
		// SAFETY: as above, `desc` is null or points into FFmpeg's static table.
		let desc = unsafe { desc.as_ref() }?;
		// SAFETY: `desc` is a valid descriptor.
		if unsafe { ffi::av_pix_fmt_desc_get_id(desc) } as c_int != format {
			continue;
		}
		// FFmpeg outputs the planes of a separate_colour_plane_flag stream as monochrome, like
		// ChromaArrayType 0.
		let chroma_array_type = match (desc.nb_components, desc.log2_chroma_w, desc.log2_chroma_h) {
			(1, _, _) => 0,
			(3, 1, 1) => 1,
			(3, 1, 0) => 2,
			(3, 0, 0) => 3,
			_ => return None,
		};
		return Some((chroma_array_type, desc.comp[0].depth.into()));
	}
}

/// Parses `units`, NAL units without start codes, with a fresh FFmpeg `hevc` parser, returning
/// what it reports of the last, a slice segment, or `None` where it stops short of the
/// segment's picture order count or logs a warning or an error.
fn ffmpeg(units: &[&[u8]]) -> Option<Reference> {
	hook_log();
	let mut stream = Vec::new();
	for unit in units {
		stream.extend_from_slice(&[0, 0, 0, 1]);
		stream.extend_from_slice(unit);
	}
	let size = c_int::try_from(stream.len()).ok()?;
	// FFmpeg's bit readers may read this far past the end.
	stream.resize(stream.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize, 0);

	let mut context = ffmpeg_next::codec::Context::new();
	let parser = ParserContext::new()?;
	WARNED.with(|warned| warned.set(false));
	// SAFETY: both contexts are valid and exclusively ours for the call, and `stream` holds
	// `size` bytes and the padding FFmpeg reads past them.
	let reference = unsafe {
		let avctx = context.as_mut_ptr();
		let s = parser.0;
		(*avctx).codec_id = ffi::AVCodecID::AV_CODEC_ID_HEVC;
		// Refuse cropping offsets that leave no picture, which FFmpeg otherwise discards.
		(*avctx).err_recognition = ffi::AV_EF_EXPLODE;
		// One call parses every unit in the buffer.
		(*s).flags |= ffi::PARSER_FLAG_COMPLETE_FRAMES;
		// The parser writes the picture order count, at least -2^16, last, so a value it
		// cannot take says it stopped before.
		(*s).output_picture_number = c_int::MIN;
		let (mut out, mut out_size) = (ptr::null_mut(), 0);
		ffi::av_parser_parse2(
			s,
			avctx,
			&mut out,
			&mut out_size,
			stream.as_ptr(),
			size,
			ffi::AV_NOPTS_VALUE,
			ffi::AV_NOPTS_VALUE,
			0,
		);
		Reference {
			coded: ((*s).coded_width, (*s).coded_height),
			cropped: ((*s).width, (*s).height),
			format: (*s).format,
			profile: (*avctx).profile,
			level: (*avctx).level,
			frame_rate: ((*avctx).framerate.num, (*avctx).framerate.den),
			key_frame: (*s).key_frame,
			pict_type: (*s).pict_type,
			poc: (*s).output_picture_number,
		}
	};
	let warned = WARNED.with(Cell::get);
	(reference.poc != c_int::MIN && !warned).then_some(reference)
}

/// An FFmpeg `hevc` parser context, closed on drop.
struct ParserContext(*mut ffi::AVCodecParserContext);

impl ParserContext {
	fn new() -> Option<Self> {
		// SAFETY: FFmpeg returns null or a context the caller owns until `av_parser_close`.
		let parser = unsafe { ffi::av_parser_init(ffi::AVCodecID::AV_CODEC_ID_HEVC) };
		(!parser.is_null()).then_some(Self(parser))
	}
}

impl Drop for ParserContext {
	fn drop(&mut self) {
		// SAFETY: the context came from `av_parser_init` and is closed only here.
		unsafe { ffi::av_parser_close(self.0) }
	}
}

thread_local! {
	/// Whether FFmpeg logged a warning or an error on this thread since it was last cleared.
	static WARNED: Cell<bool> = const { Cell::new(false) };
}

/// Routes FFmpeg's log, process-wide and silently, through [`on_log`], which records on the
/// logging thread whether FFmpeg warned. The parser logs on the calling thread.
fn hook_log() {
	static HOOK: Once = Once::new();
	HOOK.call_once(|| install(ffi::av_log_set_callback));
}

/// Installs [`on_log`] with `set`, generic over the `va_list` FFmpeg passes, whose Rust type
/// differs between targets.
fn install<V>(set: unsafe extern "C" fn(Option<unsafe extern "C" fn(*mut c_void, c_int, *const c_char, V)>)) {
	// SAFETY: `on_log` reads no argument but the level, and cannot unwind.
	unsafe { set(Some(on_log::<V>)) }
}

unsafe extern "C" fn on_log<V>(_: *mut c_void, level: c_int, _: *const c_char, _: V) {
	if level <= ffi::AV_LOG_WARNING {
		// Fails only while the thread exits, when no comparison is running.
		let _ = WARNED.try_with(|warned| warned.set(true));
	}
}
