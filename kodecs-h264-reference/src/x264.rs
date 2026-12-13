//! x264's encoder, linked from the `.#reference` shell's build, tuned `zerolatency`.

use std::ffi::{CStr, c_int};
use std::mem::MaybeUninit;
use std::ptr::{null_mut, slice_from_raw_parts};

use kodecs_h264_harness::encode::{Chunk, Rate, Settings};
use kodecs_h264_harness::{Error, Picture, Result, source::Frame};

use crate::sys;

/// One of x264's speed presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
	/// The fastest.
	Ultrafast,
	/// Fast, and the usual choice for live streams.
	Veryfast,
	/// x264's default.
	Medium,
}

impl Preset {
	/// Its name, as x264 takes it.
	pub fn name(self) -> &'static str {
		self.c_name().to_str().expect("preset names are ASCII")
	}

	fn c_name(self) -> &'static CStr {
		match self {
			Self::Ultrafast => c"ultrafast",
			Self::Veryfast => c"veryfast",
			Self::Medium => c"medium",
		}
	}
}

/// How to configure x264 beyond the [`Settings`] every encoder shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
	/// The speed preset.
	pub preset: Preset,
	/// Sliced threads, `zerolatency`'s default: each thread codes a slice of every frame, so frames
	/// come out without delay, at a cost in compression. Without, threads code successive frames,
	/// each thread past the first holding output back a frame.
	pub sliced: bool,
	/// Constrained Baseline, which kodecs-h264's decoder decodes, rather than the preset's tools.
	pub baseline: bool,
	/// Output each picture's reconstruction, fully deblocked, which costs a little speed.
	pub reconstruct: bool,
}

/// An x264 encoder.
pub struct Encoder {
	encoder: *mut sys::x264_t,
	width: usize,
	height: usize,
	reconstruct: bool,
	flushing: bool,
	/// The id of the access unit the last call output, if it output one.
	ready: Option<u64>,
	/// That access unit's bytes.
	out: Vec<u8>,
	/// Its reconstruction, with `reconstruct`.
	picture: Frame,
}

impl Encoder {
	/// Opens an encoder for `settings`.
	pub fn new(settings: &Settings, config: Config) -> Result<Self> {
		let int = |value: usize| c_int::try_from(value).map_err(|_| Error::Unsupported(format!("{value} for x264")));
		let mut param = MaybeUninit::<sys::x264_param_t>::zeroed();
		// SAFETY: the param is writable, and both names are NUL-terminated.
		let set = unsafe {
			sys::x264_param_default_preset(
				param.as_mut_ptr(),
				config.preset.c_name().as_ptr(),
				c"zerolatency".as_ptr(),
			)
		};
		if set != 0 {
			return Err(fail("x264 refused its preset"));
		}
		// SAFETY: x264_param_default_preset initialized every field.
		let param = unsafe { param.assume_init_mut() };
		param.i_log_level = sys::X264_LOG_NONE;
		param.i_width = int(settings.width)?;
		param.i_height = int(settings.height)?;
		param.i_csp = sys::X264_CSP_I420 as c_int;
		let (num, den) = settings.fps;
		param.i_fps_num = num;
		param.i_fps_den = den;
		// Timestamps count frames.
		param.i_timebase_num = den;
		param.i_timebase_den = num;
		param.b_vfr_input = 0;
		param.i_threads = int(settings.threads)?;
		param.b_sliced_threads = c_int::from(config.sliced);
		param.i_keyint_max = if settings.intra {
			1
		} else {
			sys::X264_KEYINT_MAX_INFINITE as c_int
		};
		// Match the requested IDR cadence even across slide changes.
		param.i_scenecut_threshold = 0;
		param.b_annexb = 1;
		param.b_repeat_headers = 1;
		param.b_full_recon = c_int::from(config.reconstruct);
		match settings.rate {
			Rate::Bitrate(bitrate) => {
				let kbps = int(bitrate as usize / 1000)?;
				param.rc.i_rc_method = sys::X264_RC_ABR as c_int;
				param.rc.i_bitrate = kbps;
				param.rc.i_vbv_max_bitrate = kbps;
				// One frame's worth, in kbit.
				param.rc.i_vbv_buffer_size = (kbps * den as c_int / num as c_int).max(1);
			}
			Rate::Qp(qp) => {
				param.rc.i_rc_method = sys::X264_RC_CQP as c_int;
				param.rc.i_qp_constant = qp.into();
				// I pictures at the QP itself, not the step below it x264 gives them by default.
				param.rc.f_ip_factor = 1.0;
			}
		}
		if config.baseline {
			// SAFETY: the param is initialized and the profile name NUL-terminated.
			if unsafe { sys::x264_param_apply_profile(param, c"baseline".as_ptr()) } != 0 {
				return Err(fail("x264 refused the Baseline profile"));
			}
		}
		// SAFETY: the param is initialized; x264 copies it.
		let encoder = unsafe { sys::x264_encoder_open_165(param) };
		if encoder.is_null() {
			return Err(fail("x264 refused its parameters"));
		}
		Ok(Self {
			encoder,
			width: settings.width,
			height: settings.height,
			reconstruct: config.reconstruct,
			flushing: false,
			ready: None,
			out: Vec::new(),
			picture: Frame {
				width: settings.width,
				height: settings.height,
				data: Vec::new(),
			},
		})
	}

	/// Encodes `picture`, or with null, outputs a frame x264 held.
	fn encode(&mut self, picture: *mut sys::x264_picture_t) -> Result<()> {
		let mut nals = null_mut();
		let mut count = 0;
		// SAFETY: zeroed is a valid x264_picture_t, all integers and null pointers.
		let mut out: sys::x264_picture_t = unsafe { std::mem::zeroed() };
		// SAFETY: the encoder is open, `picture` is null or describes a frame that outlives the
		// call, and the outputs are writable.
		let size = unsafe { sys::x264_encoder_encode(self.encoder, &mut nals, &mut count, picture, &mut out) };
		self.ready = None;
		let size = usize::try_from(size).map_err(|_| fail("x264 failed to encode"))?;
		if size == 0 {
			return Ok(());
		}
		// SAFETY: x264 output `size` bytes of NAL units, one after another from the first's
		// payload, valid until the next call into the encoder.
		let bytes = unsafe { &*slice_from_raw_parts((*nals).p_payload.cast_const(), size) };
		self.out.clear();
		self.out.extend_from_slice(bytes);
		if self.reconstruct {
			self.copy_reconstruction(&out.img)?;
		}
		self.ready = Some(u64::try_from(out.i_pts).map_err(|_| fail("x264 output a negative timestamp"))?);
		Ok(())
	}

	/// Copies x264's reconstruction, which it keeps as NV12, out as I420.
	fn copy_reconstruction(&mut self, img: &sys::x264_image_t) -> Result<()> {
		let (width, height) = (self.width, self.height);
		let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
		let stride = |index: usize| usize::try_from(img.i_stride[index]).ok();
		let (Some(luma), Some(chroma)) = (stride(0), stride(1)) else {
			return Err(fail("x264 output a reconstruction with negative strides"));
		};
		if img.i_csp & sys::X264_CSP_MASK as c_int != sys::X264_CSP_NV12 as c_int
			|| img.i_plane != 2
			|| luma < width
			|| chroma < 2 * chroma_width
			|| img.plane[..2].iter().any(|plane| plane.is_null())
		{
			return Err(fail("x264 output a reconstruction that isn't NV12 of the frame's size"));
		}
		// SAFETY: x264 output a reconstruction of these strides, at least the frame's size (it
		// pads to whole macroblocks), valid until the next call into the encoder.
		let (y, uv) = unsafe {
			(
				&*slice_from_raw_parts(img.plane[0].cast_const(), (height - 1) * luma + width),
				&*slice_from_raw_parts(
					img.plane[1].cast_const(),
					(chroma_height - 1) * chroma + 2 * chroma_width,
				),
			)
		};
		let data = &mut self.picture.data;
		data.clear();
		for row in 0..height {
			data.extend_from_slice(&y[row * luma..][..width]);
		}
		for offset in 0..2 {
			for row in 0..chroma_height {
				data.extend(uv[row * chroma..][..2 * chroma_width].iter().skip(offset).step_by(2));
			}
		}
		Ok(())
	}
}

impl kodecs_h264_harness::Encoder for Encoder {
	fn send(&mut self, frame: &Picture<'_>, key: bool) -> Result<()> {
		if (frame.width, frame.height) != (self.width, self.height) {
			return Err(Error::Unsupported(format!(
				"a {}x{} frame for a {}x{} encoder",
				frame.width, frame.height, self.width, self.height
			)));
		}
		// SAFETY: zeroed is a valid x264_picture_t, which x264_picture_init then fills in.
		let mut picture: sys::x264_picture_t = unsafe { std::mem::zeroed() };
		// SAFETY: the picture is writable.
		unsafe { sys::x264_picture_init(&mut picture) };
		if key {
			picture.i_type = sys::X264_TYPE_IDR as c_int;
		}
		picture.img.i_csp = sys::X264_CSP_I420 as c_int;
		picture.img.i_plane = 3;
		for (index, plane) in frame.planes.iter().enumerate() {
			// x264 only reads its input.
			picture.img.plane[index] = plane.data.as_ptr().cast_mut();
			picture.img.i_stride[index] =
				c_int::try_from(plane.stride).map_err(|_| Error::Unsupported("a stride over 2 GiB".into()))?;
		}
		picture.i_pts = i64::try_from(frame.id).map_err(|_| Error::Unsupported("an id over i64".into()))?;
		self.encode(&mut picture)
	}

	fn flush(&mut self) -> Result<()> {
		self.flushing = true;
		Ok(())
	}

	fn receive(&mut self) -> Result<Option<Chunk<'_>>> {
		// x264 can return nothing while it rotates past idle frame threads, so keep draining while
		// it still holds frames.
		// SAFETY: the encoder is open.
		while self.ready.is_none() && self.flushing && unsafe { sys::x264_encoder_delayed_frames(self.encoder) } > 0 {
			self.encode(null_mut())?;
		}
		let Some(id) = self.ready.take() else {
			return Ok(None);
		};
		Ok(Some(Chunk {
			id,
			data: &self.out,
			last: true,
			reconstruction: self.reconstruct.then(|| self.picture.picture(id)),
		}))
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		// SAFETY: the encoder was opened in `new` and is closed once.
		unsafe { sys::x264_encoder_close(self.encoder) };
	}
}

fn fail(detail: &str) -> Error {
	Error::Encoder(detail.into())
}
