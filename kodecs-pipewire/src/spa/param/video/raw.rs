// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use crate::spa::utils::{
	Fraction, Rectangle,
	result::{Error, SpaSuccess},
};

/// SPA pixel layout. Components are 8 bits unless specified. A is alpha and x is padding.
/// Plane order describes the image, which may share one mapping across multiple planes.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct VideoFormat(pub crate::spa::sys::spa_video_format);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl VideoFormat {
	/// Unspecified pixel format.
	pub const Unknown: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_UNKNOWN);
	/// Encoded frames with a codec-specific layout.
	pub const Encoded: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_ENCODED);

	/// 4:2:0 Y, U, V planes.
	pub const I420: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I420);
	/// 4:2:0 Y, V, U planes.
	pub const YV12: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_YV12);
	/// Packed 4:2:2 Y0, U, Y1, V.
	pub const YUY2: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_YUY2);
	/// Packed 4:2:2 U, Y0, V, Y1.
	pub const UYVY: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_UYVY);
	/// Packed 4:4:4 A, Y, U, V.
	pub const AYUV: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_AYUV);
	/// Packed 8-bit R, G, B, x in byte order.
	pub const RGBx: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGBx);
	/// Packed 8-bit B, G, R, x in byte order.
	pub const BGRx: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_BGRx);
	/// Packed 8-bit x, R, G, B in byte order.
	pub const xRGB: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_xRGB);
	/// Packed 8-bit x, B, G, R in byte order.
	pub const xBGR: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_xBGR);
	/// Packed 8-bit R, G, B, A in byte order.
	pub const RGBA: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGBA);
	/// Packed 8-bit B, G, R, A in byte order.
	pub const BGRA: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_BGRA);
	/// Packed 8-bit A, R, G, B in byte order.
	pub const ARGB: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_ARGB);
	/// Packed 8-bit A, B, G, R in byte order.
	pub const ABGR: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_ABGR);
	/// Packed 8-bit R, G, B in byte order.
	pub const RGB: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGB);
	/// Packed 8-bit B, G, R in byte order.
	pub const BGR: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_BGR);
	/// 4:1:1 Y, U, V planes.
	pub const Y41B: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_Y41B);
	/// 4:2:2 Y, U, V planes.
	pub const Y42B: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_Y42B);
	/// Packed 4:2:2 Y0, V, Y1, U.
	pub const YVYU: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_YVYU);
	/// 4:4:4 Y, U, V planes.
	pub const Y444: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_Y444);
	/// Packed 10-bit 4:2:2 YUV, six pixels per four 32-bit words.
	pub const v210: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_v210);
	/// Packed 16-bit 4:2:2 YUV with two luma samples per chroma pair.
	pub const v216: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_v216);
	/// 4:2:0 Y plane followed by interleaved UV.
	pub const NV12: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_NV12);
	/// 4:2:0 Y plane followed by interleaved VU.
	pub const NV21: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_NV21);
	/// 8-bit grayscale.
	pub const GRAY8: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GRAY8);
	/// Big-endian 16-bit grayscale.
	pub const GRAY16_BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GRAY16_BE);
	/// Little-endian 16-bit grayscale.
	pub const GRAY16_LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GRAY16_LE);
	/// Packed 4:4:4 Y, U, V.
	pub const v308: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_v308);
	/// Native-endian RGB 5:6:5.
	pub const RGB16: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGB16);
	/// Native-endian BGR 5:6:5.
	pub const BGR16: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_BGR16);
	/// Native-endian RGB 5:5:5 with one padding bit.
	pub const RGB15: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGB15);
	/// Native-endian BGR 5:5:5 with one padding bit.
	pub const BGR15: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_BGR15);
	/// Packed 10-bit 4:2:2 U, Y0, V, Y1 in five bytes.
	pub const UYVP: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_UYVP);
	/// 4:2:0 Y, U, V planes followed by full-resolution alpha.
	pub const A420: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_A420);
	/// 8-bit indices into an RGB palette.
	pub const RGB8P: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGB8P);
	/// 4:1:0 Y, U, V planes.
	pub const YUV9: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_YUV9);
	/// 4:1:0 Y, V, U planes.
	pub const YVU9: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_YVU9);
	/// Packed 4:1:1 U, Y0, Y1, V, Y2, Y3.
	pub const IYU1: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_IYU1);
	/// Packed A, R, G, B with 16 bits per component.
	pub const ARGB64: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_ARGB64);
	/// Packed A, Y, U, V with 16 bits per component.
	pub const AYUV64: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_AYUV64);
	/// Packed 10-bit RGB in a 32-bit word.
	pub const r210: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_r210);
	/// 10-bit 4:2:0 Y, U, V planes in big-endian 16-bit words.
	pub const I420_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I420_10BE);
	/// 10-bit 4:2:0 Y, U, V planes in little-endian 16-bit words.
	pub const I420_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I420_10LE);
	/// 10-bit 4:2:2 Y, U, V planes in big-endian 16-bit words.
	pub const I422_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I422_10BE);
	/// 10-bit 4:2:2 Y, U, V planes in little-endian 16-bit words.
	pub const I422_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I422_10LE);
	/// 10-bit 4:4:4 Y, U, V planes in big-endian 16-bit words.
	pub const Y444_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_Y444_10BE);
	/// 10-bit 4:4:4 Y, U, V planes in little-endian 16-bit words.
	pub const Y444_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_Y444_10LE);
	/// Full-resolution G, B, R planes.
	pub const GBR: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBR);
	/// 10-bit G, B, R planes in big-endian 16-bit words.
	pub const GBR_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBR_10BE);
	/// 10-bit G, B, R planes in little-endian 16-bit words.
	pub const GBR_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBR_10LE);
	/// 4:2:2 Y plane followed by interleaved UV.
	pub const NV16: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_NV16);
	/// 4:4:4 Y plane followed by interleaved UV.
	pub const NV24: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_NV24);
	/// NV12 with 64×32 tiles in zigzag order.
	pub const NV12_64Z32: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_NV12_64Z32);
	/// 10-bit 4:2:0 Y, U, V, A planes in big-endian 16-bit words.
	pub const A420_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_A420_10BE);
	/// 10-bit 4:2:0 Y, U, V, A planes in little-endian 16-bit words.
	pub const A420_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_A420_10LE);
	/// 10-bit 4:2:2 Y, U, V, A planes in big-endian 16-bit words.
	pub const A422_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_A422_10BE);
	/// 10-bit 4:2:2 Y, U, V, A planes in little-endian 16-bit words.
	pub const A422_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_A422_10LE);
	/// 10-bit 4:4:4 Y, U, V, A planes in big-endian 16-bit words.
	pub const A444_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_A444_10BE);
	/// 10-bit 4:4:4 Y, U, V, A planes in little-endian 16-bit words.
	pub const A444_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_A444_10LE);
	/// 4:2:2 Y plane followed by interleaved VU.
	pub const NV61: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_NV61);
	/// 10-bit 4:2:0 Y and interleaved UV planes, high bits in big-endian 16-bit words.
	pub const P010_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_P010_10BE);
	/// 10-bit 4:2:0 Y and interleaved UV planes, high bits in little-endian 16-bit words.
	pub const P010_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_P010_10LE);
	/// Packed 4:4:4 U, Y, V.
	pub const IYU2: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_IYU2);
	/// Packed 4:2:2 V, Y0, U, Y1.
	pub const VYUY: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_VYUY);
	/// Full-resolution G, B, R, A planes.
	pub const GBRA: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBRA);
	/// 10-bit G, B, R, A planes in big-endian 16-bit words.
	pub const GBRA_10BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBRA_10BE);
	/// 10-bit G, B, R, A planes in little-endian 16-bit words.
	pub const GBRA_10LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBRA_10LE);
	/// 12-bit G, B, R planes in big-endian 16-bit words.
	pub const GBR_12BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBR_12BE);
	/// 12-bit G, B, R planes in little-endian 16-bit words.
	pub const GBR_12LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBR_12LE);
	/// 12-bit G, B, R, A planes in big-endian 16-bit words.
	pub const GBRA_12BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBRA_12BE);
	/// 12-bit G, B, R, A planes in little-endian 16-bit words.
	pub const GBRA_12LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_GBRA_12LE);
	/// 12-bit 4:2:0 Y, U, V planes in big-endian 16-bit words.
	pub const I420_12BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I420_12BE);
	/// 12-bit 4:2:0 Y, U, V planes in little-endian 16-bit words.
	pub const I420_12LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I420_12LE);
	/// 12-bit 4:2:2 Y, U, V planes in big-endian 16-bit words.
	pub const I422_12BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I422_12BE);
	/// 12-bit 4:2:2 Y, U, V planes in little-endian 16-bit words.
	pub const I422_12LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_I422_12LE);
	/// 12-bit 4:4:4 Y, U, V planes in big-endian 16-bit words.
	pub const Y444_12BE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_Y444_12BE);
	/// 12-bit 4:4:4 Y, U, V planes in little-endian 16-bit words.
	pub const Y444_12LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_Y444_12LE);

	/// Packed RGBA with 16-bit floating-point components.
	pub const RGBA_F16: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGBA_F16);
	/// Packed RGBA with 32-bit floating-point components.
	pub const RGBA_F32: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGBA_F32);

	/// 32-bit x:R:G:B 2:10:10:10 little endian
	pub const xRGB_210LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_xRGB_210LE);
	/// 32-bit x:B:G:R 2:10:10:10 little endian
	pub const xBGR_210LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_xBGR_210LE);
	/// 32-bit R:G:B:x 10:10:10:2 little endian
	pub const RGBx_102LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGBx_102LE);
	/// 32-bit B:G:R:x 10:10:10:2 little endian
	pub const BGRx_102LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_BGRx_102LE);
	/// 32-bit A:R:G:B 2:10:10:10 little endian
	pub const ARGB_210LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_ARGB_210LE);
	/// 32-bit A:B:G:R 2:10:10:10 little endian
	pub const ABGR_210LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_ABGR_210LE);
	/// 32-bit R:G:B:A 10:10:10:2 little endian
	pub const RGBA_102LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_RGBA_102LE);
	/// 32-bit B:G:R:A 10:10:10:2 little endian
	pub const BGRA_102LE: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_BGRA_102LE);

	/* Aliases */
	/// DSP alias for [`RGBA_F32`](Self::RGBA_F32).
	pub const DSP_F32: Self = Self(crate::spa::sys::SPA_VIDEO_FORMAT_DSP_F32);

	/// Obtain a [`VideoFormat`] from a raw `spa_video_format` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_video_format) -> Self {
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_video_format`] representing this `VideoFormat`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_video_format {
		self.0
	}
}

bitflags::bitflags! {
	/// Timing, alpha and memory layout flags for raw video.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct VideoFlags: u32 {
		/// no flags
		const NONE = crate::spa::sys::SPA_VIDEO_FLAG_NONE;
		/// Variable frame rate. See [`VideoInfoRaw::max_framerate`] for the upper bound.
		const VARIABLE_FPS = crate::spa::sys::SPA_VIDEO_FLAG_VARIABLE_FPS;
		/// Each color has been scaled by the alpha value.
		const PREMULTIPLIED_ALPHA = crate::spa::sys::SPA_VIDEO_FLAG_PREMULTIPLIED_ALPHA;
		/// use the format modifier
		const MODIFIER = crate::spa::sys::SPA_VIDEO_FLAG_MODIFIER;

		/// format modifier was not fixated yet
		const MODIFIER_FIXATION_REQUIRED = crate::spa::sys::SPA_VIDEO_FLAG_MODIFIER_FIXATION_REQUIRED;
	}
}

/// How fields are arranged within video frames.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct VideoInterlaceMode(pub crate::spa::sys::spa_video_interlace_mode);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl VideoInterlaceMode {
	/// all frames are progressive
	pub const Progressive: Self = Self(crate::spa::sys::SPA_VIDEO_INTERLACE_MODE_PROGRESSIVE);
	/// 2 fields are interleaved in one video frame.
	/// Extra buffer flags describe the field order.
	pub const Interleaved: Self = Self(crate::spa::sys::SPA_VIDEO_INTERLACE_MODE_INTERLEAVED);
	/// frames contain both interlaced and progressive video, the buffer flags describe the frame fields.
	pub const Mixed: Self = Self(crate::spa::sys::SPA_VIDEO_INTERLACE_MODE_MIXED);
	/// 2 fields are stored in one buffer, use the frame ID to get access to the required field. For multiview (the 'views'
	/// property > 1) the fields of view N can be found at frame ID (N * 2) and (N * 2) + 1. Each field has only half the
	/// amount of lines as noted in the height property. This mode requires multiple spa_data to describe the fields.
	pub const Fields: Self = Self(crate::spa::sys::SPA_VIDEO_INTERLACE_MODE_FIELDS);

	/// Obtain a [`VideoInterlaceMode`] from a raw `spa_video_interlace_mode` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_video_interlace_mode) -> Self {
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_video_interlace_mode`] representing this `VideoInterlaceMode`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_video_interlace_mode {
		self.0
	}
}

/// Rust representation of [`crate::spa::sys::spa_video_info_raw`].
#[repr(transparent)]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct VideoInfoRaw(crate::spa::sys::spa_video_info_raw);

impl VideoInfoRaw {
	/// Start with progressive video, unknown format and zeroed dimensions and rates.
	pub fn new() -> Self {
		Self(crate::spa::sys::spa_video_info_raw {
			format: VideoFormat::Unknown.as_raw(),
			flags: 0,
			modifier: 0,
			size: Rectangle { width: 0, height: 0 },
			framerate: Fraction { num: 0, denom: 0 },
			max_framerate: Fraction { num: 0, denom: 0 },
			views: 0,
			interlace_mode: VideoInterlaceMode::Progressive.as_raw(),
			pixel_aspect_ratio: Fraction { num: 0, denom: 0 },
			multiview_mode: 0,
			multiview_flags: 0,
			chroma_site: 0,
			color_range: 0,
			color_matrix: 0,
			transfer_function: 0,
			color_primaries: 0,
		})
	}

	/// Set the pixel layout.
	pub fn set_format(&mut self, format: VideoFormat) {
		self.0.format = format.as_raw();
	}

	/// Pixel layout.
	pub fn format(self) -> VideoFormat {
		VideoFormat::from_raw(self.0.format)
	}

	/// Set the raw video flags.
	pub fn set_flags(&mut self, flags: VideoFlags) {
		self.0.flags = flags.bits();
	}

	/// Raw video flags.
	pub fn flags(self) -> VideoFlags {
		VideoFlags::from_bits_retain(self.0.flags)
	}

	/// Set the DRM format modifier for DMA-BUF storage.
	pub fn set_modifier(&mut self, modifier: u64) {
		self.0.modifier = modifier;
	}

	/// DRM format modifier for DMA-BUF storage.
	pub fn modifier(self) -> u64 {
		self.0.modifier
	}

	/// Set the frame dimensions in pixels.
	pub fn set_size(&mut self, size: Rectangle) {
		self.0.size = size;
	}

	/// Frame dimensions in pixels.
	pub fn size(self) -> Rectangle {
		self.0.size
	}

	/// Set the frame rate in frames per second.
	pub fn set_framerate(&mut self, framerate: Fraction) {
		self.0.framerate = framerate;
	}

	/// Frame rate in frames per second.
	pub fn framerate(self) -> Fraction {
		self.0.framerate
	}

	/// Set the maximum variable frame rate in frames per second.
	pub fn set_max_framerate(&mut self, max_framerate: Fraction) {
		self.0.max_framerate = max_framerate;
	}

	/// Maximum variable frame rate in frames per second.
	pub fn max_framerate(self) -> Fraction {
		self.0.max_framerate
	}

	/// Set the number of views per frame.
	pub fn set_views(&mut self, views: u32) {
		self.0.views = views;
	}

	/// Number of views per frame.
	pub fn views(self) -> u32 {
		self.0.views
	}

	/// Set the field arrangement.
	pub fn set_interlace_mode(&mut self, interlace_mode: VideoInterlaceMode) {
		self.0.interlace_mode = interlace_mode.as_raw();
	}

	/// Field arrangement.
	pub fn interlace_mode(self) -> VideoInterlaceMode {
		VideoInterlaceMode::from_raw(self.0.interlace_mode)
	}

	/// Set the ratio of pixel width to pixel height.
	pub fn set_pixel_aspect_ratio(&mut self, pixel_aspect_ratio: Fraction) {
		self.0.pixel_aspect_ratio = pixel_aspect_ratio;
	}

	/// Ratio of pixel width to pixel height.
	pub fn pixel_aspect_ratio(self) -> Fraction {
		self.0.pixel_aspect_ratio
	}

	/// Set the SPA multiview packing mode.
	pub fn set_multiview_mode(&mut self, multiview_mode: i32) {
		self.0.multiview_mode = multiview_mode;
	}

	/// SPA multiview packing mode.
	pub fn multiview_mode(self) -> i32 {
		self.0.multiview_mode
	}

	/// Set the SPA multiview flags.
	pub fn set_multiview_flags(&mut self, multiview_flags: u32) {
		self.0.multiview_flags = multiview_flags;
	}

	/// SPA multiview flags.
	pub fn multiview_flags(self) -> u32 {
		self.0.multiview_flags
	}

	/// Set the SPA chroma sample location.
	pub fn set_chroma_site(&mut self, chroma_site: u32) {
		self.0.chroma_site = chroma_site;
	}

	/// SPA chroma sample location.
	pub fn chroma_site(self) -> u32 {
		self.0.chroma_site
	}

	/// Set the SPA component range (full or limited).
	pub fn set_color_range(&mut self, color_range: u32) {
		self.0.color_range = color_range;
	}

	/// SPA component range (full or limited).
	pub fn color_range(self) -> u32 {
		self.0.color_range
	}

	/// Set the SPA color conversion matrix ID.
	pub fn set_color_matrix(&mut self, color_matrix: u32) {
		self.0.color_matrix = color_matrix;
	}

	/// SPA color conversion matrix ID.
	pub fn color_matrix(self) -> u32 {
		self.0.color_matrix
	}

	/// Set the SPA transfer function ID.
	pub fn set_transfer_function(&mut self, transfer_function: u32) {
		self.0.transfer_function = transfer_function;
	}

	/// SPA transfer function ID.
	pub fn transfer_function(self) -> u32 {
		self.0.transfer_function
	}

	/// Set the SPA color primaries ID.
	pub fn set_color_primaries(&mut self, color_primaries: u32) {
		self.0.color_primaries = color_primaries;
	}

	/// SPA color primaries ID.
	pub fn color_primaries(self) -> u32 {
		self.0.color_primaries
	}

	/// Apply negotiated video properties. Clears all flags and restores only the modifier
	/// flags indicated by the POD. Other omitted fields keep their previous values.
	/// Returns `EINVAL` without modifying `self` for a non-format object, invalid framing
	/// or a malformed video property; properties of an unexpected type are ignored.
	/// Check the media type separately.
	pub fn parse(&mut self, format: &crate::spa::pod::Pod) -> Result<SpaSuccess, Error> {
		crate::spa::param::format_utils::video(format, self)
	}

	/// Obtain a [`VideoInfoRaw`] from a raw `spa_video_info_raw` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_video_info_raw) -> Self {
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_video_info_raw`] representing this `VideoInfoRaw`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_video_info_raw {
		self.0
	}
}

impl Default for VideoInfoRaw {
	fn default() -> Self {
		Self::new()
	}
}
