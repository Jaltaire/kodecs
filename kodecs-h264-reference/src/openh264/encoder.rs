//! OpenH264's encoder, from the same library as its decoder.

use std::ffi::{c_int, c_void};
use std::ptr::{null_mut, slice_from_raw_parts};

use openh264_sys2::{
	CAMERA_VIDEO_REAL_TIME, CONSTANT_ID, ENCODER_OPTION_TRACE_LEVEL, ISVCEncoder, RC_BITRATE_MODE, RC_OFF_MODE,
	SEncParamExt, SFrameBSInfo, SM_FIXEDSLCNUM_SLICE, SM_SINGLE_SLICE, SSourcePicture, WELS_LOG_QUIET, videoFormatI420,
	videoFrameTypeInvalid, videoFrameTypeSkip,
};

use kodecs_h264_harness::encode::{Chunk, Rate, Settings};
use kodecs_h264_harness::{Error, Picture, Result};

use super::library;

/// The most threads OpenH264's encoder codes on, its `MAX_THREADS_NUM`.
pub const MAX_THREADS: usize = 4;

/// An OpenH264 encoder in its real-time camera mode, Constrained Baseline. With more than one
/// thread, up to [`MAX_THREADS`], it codes a slice per thread, as it can only thread slices.
pub struct Encoder {
	encoder: *mut ISVCEncoder,
	/// Whether `InitializeExt` succeeded, so `Drop` must `Uninitialize`.
	initialized: bool,
	settings: Settings,
	/// The id of the access unit the last call output, if it output one.
	ready: Option<u64>,
	/// That access unit's bytes.
	out: Vec<u8>,
}

impl Encoder {
	/// Opens an encoder for `settings`.
	pub fn new(settings: &Settings) -> Result<Self> {
		let int =
			|value: usize| c_int::try_from(value).map_err(|_| Error::Unsupported(format!("{value} for OpenH264")));
		let mut encoder = null_mut();
		// SAFETY: WelsCreateSVCEncoder writes an encoder, or leaves null on failure.
		let created = unsafe { library().WelsCreateSVCEncoder(&mut encoder) };
		if created != 0 || encoder.is_null() {
			return Err(fail("OpenH264 failed to create an encoder", created));
		}
		let mut this = Self {
			encoder,
			initialized: false,
			settings: *settings,
			ready: None,
			out: Vec::new(),
		};

		// Quiet before initializing, which warns that without frame skipping its rate control may
		// overshoot: every frame must be coded here, so the curves measure the bits it spent.
		let mut quiet = WELS_LOG_QUIET;
		// SAFETY: the trace level option reads one int.
		let set = unsafe {
			(this.vtable().SetOption.unwrap())(
				this.encoder,
				ENCODER_OPTION_TRACE_LEVEL,
				(&raw mut quiet).cast::<c_void>(),
			)
		};
		if set != 0 {
			return Err(fail("OpenH264 refused its trace level", set));
		}
		let mut params = SEncParamExt::default();
		// SAFETY: the encoder was just created and the params are writable.
		let got = unsafe { (this.vtable().GetDefaultParams.unwrap())(this.encoder, &mut params) };
		if got != 0 {
			return Err(fail("OpenH264 has no default parameters", got));
		}
		let (num, den) = settings.fps;
		let fps = num as f32 / den as f32;
		// OpenH264 clamps its threads to MAX_THREADS_NUM, so more would code that many slices on four.
		if settings.threads > MAX_THREADS {
			return Err(Error::Unsupported(format!(
				"{} threads: OpenH264 codes on at most {MAX_THREADS}",
				settings.threads
			)));
		}
		let threads = u16::try_from(settings.threads).map_err(|_| Error::Unsupported("over 65535 threads".into()))?;
		params.iUsageType = CAMERA_VIDEO_REAL_TIME;
		params.iPicWidth = int(settings.width)?;
		params.iPicHeight = int(settings.height)?;
		params.fMaxFrameRate = fps;
		params.iTemporalLayerNum = 1;
		params.iSpatialLayerNum = 1;
		// No IDR after the first, at a period or a scene cut, unless every picture is to be intra,
		// and every frame coded: a skipped frame would leave its picture out.
		params.uiIntraPeriod = u32::from(settings.intra);
		params.bEnableSceneChangeDetect = false;
		params.bEnableFrameSkip = false;
		params.eSpsPpsIdStrategy = CONSTANT_ID;
		params.iMultipleThreadIdc = threads;
		// Load balancing moves slice boundaries by how long each thread took, which differs run to run.
		params.bUseLoadBalancing = false;
		let layer = &mut params.sSpatialLayers[0];
		layer.iVideoWidth = params.iPicWidth;
		layer.iVideoHeight = params.iPicHeight;
		layer.fFrameRate = fps;
		match settings.rate {
			Rate::Bitrate(bitrate) => {
				let bitrate = int(bitrate as usize)?;
				params.iRCMode = RC_BITRATE_MODE;
				params.iTargetBitrate = bitrate;
				params.iMaxBitrate = bitrate;
				layer.iSpatialBitrate = bitrate;
				layer.iMaxSpatialBitrate = bitrate;
				// H.264's whole QP range, as x264 has by default: given none, OpenH264 caps QP at
				// 42, so it overshoots low bitrates. It raises the minimum to its own floor.
				params.iMinQp = 1;
				params.iMaxQp = 51;
			}
			Rate::Qp(qp) => {
				params.iRCMode = RC_OFF_MODE;
				layer.iDLayerQp = qp.into();
				params.iMinQp = qp.into();
				params.iMaxQp = qp.into();
				// Every macroblock at the QP, as x264 codes them without rate control.
				params.bEnableAdaptiveQuant = false;
			}
		}
		if threads > 1 {
			layer.sSliceArgument.uiSliceMode = SM_FIXEDSLCNUM_SLICE;
			layer.sSliceArgument.uiSliceNum = u32::from(threads);
		} else {
			layer.sSliceArgument.uiSliceMode = SM_SINGLE_SLICE;
		}
		// SAFETY: the encoder was created and the params outlive the call.
		let initialized = unsafe { (this.vtable().InitializeExt.unwrap())(this.encoder, &params) };
		if initialized != 0 {
			return Err(fail("OpenH264 refused its parameters", initialized));
		}
		this.initialized = true;
		Ok(this)
	}

	fn vtable(&self) -> &openh264_sys2::ISVCEncoderVtbl {
		// SAFETY: a created encoder points at its vtable until WelsDestroySVCEncoder.
		unsafe { &**self.encoder }
	}
}

impl kodecs_h264_harness::Encoder for Encoder {
	fn send(&mut self, frame: &Picture<'_>, key: bool) -> Result<()> {
		let Settings { width, height, fps, .. } = self.settings;
		if (frame.width, frame.height) != (width, height) {
			return Err(Error::Unsupported(format!(
				"a {}x{} frame for a {width}x{height} encoder",
				frame.width, frame.height
			)));
		}
		let mut source = SSourcePicture {
			iColorFormat: videoFormatI420 as c_int,
			iPicWidth: width as c_int,
			iPicHeight: height as c_int,
			// Milliseconds, which its rate control reads.
			uiTimeStamp: (frame.id * 1000 * u64::from(fps.1) / u64::from(fps.0)) as i64,
			..Default::default()
		};
		for (index, plane) in frame.planes.iter().enumerate() {
			// OpenH264 only reads its input.
			source.pData[index] = plane.data.as_ptr().cast_mut();
			source.iStride[index] =
				c_int::try_from(plane.stride).map_err(|_| Error::Unsupported("a stride over 2 GiB".into()))?;
		}
		if key {
			// SAFETY: library() checks OpenH264 2.7.0. WelsCreateSVCEncoder returns the
			// C++ object directly. Its codec_api.h virtual method takes an int layer ID
			// after bIDR, omitted in the C declaration that openh264-sys2 binds.
			type ForceIntraFrame = unsafe extern "C" fn(*mut ISVCEncoder, bool, c_int) -> c_int;
			let force: ForceIntraFrame = unsafe { std::mem::transmute(self.vtable().ForceIntraFrame.unwrap()) };
			// SAFETY: the initialized encoder is exclusively borrowed, and -1 selects all layers.
			let forced = unsafe { force(self.encoder, true, -1) };
			if forced != 0 {
				return Err(fail("OpenH264 refused the IDR request", forced));
			}
		}
		let mut info = SFrameBSInfo::default();
		self.ready = None;
		// SAFETY: the source describes a frame of the encoder's size that outlives the call, and
		// `info` is writable.
		let encoded = unsafe { (self.vtable().EncodeFrame.unwrap())(self.encoder, &source, &mut info) };
		if encoded != 0 {
			return Err(fail("OpenH264 failed to encode", encoded));
		}
		if info.eFrameType == videoFrameTypeSkip || info.eFrameType == videoFrameTypeInvalid {
			return Err(fail("OpenH264 coded no picture for a frame", info.eFrameType));
		}
		self.out.clear();
		let layers = usize::try_from(info.iLayerNum).unwrap_or(0).min(info.sLayerInfo.len());
		for layer in &info.sLayerInfo[..layers] {
			let nals = usize::try_from(layer.iNalCount).unwrap_or(0);
			// SAFETY: OpenH264 output `iNalCount` NAL unit lengths for the layer, valid until the
			// next call into the encoder.
			let lengths = unsafe { &*slice_from_raw_parts(layer.pNalLengthInByte.cast_const(), nals) };
			let len = lengths.iter().map(|&len| usize::try_from(len).unwrap_or(0)).sum();
			// SAFETY: the layer's NAL units lie one after another in its buffer, `len` bytes in all.
			let bytes = unsafe { &*slice_from_raw_parts(layer.pBsBuf.cast_const(), len) };
			self.out.extend_from_slice(bytes);
		}
		self.ready = Some(frame.id);
		Ok(())
	}

	fn flush(&mut self) -> Result<()> {
		// It outputs every frame from the call that took it.
		Ok(())
	}

	fn receive(&mut self) -> Result<Option<Chunk<'_>>> {
		let Some(id) = self.ready.take() else {
			return Ok(None);
		};
		Ok(Some(Chunk {
			id,
			data: &self.out,
			last: true,
			// OpenH264 exposes no reconstruction.
			reconstruction: None,
		}))
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		// SAFETY: the encoder was created in `new`, uninitialized only if it was initialized, and
		// destroyed once.
		unsafe {
			if self.initialized {
				(self.vtable().Uninitialize.unwrap())(self.encoder);
			}
			library().WelsDestroySVCEncoder(self.encoder);
		}
	}
}

/// A nonzero result OpenH264's encoder returned.
#[derive(Debug)]
struct Failure(&'static str, i32);

impl std::fmt::Display for Failure {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{} ({})", self.0, self.1)
	}
}

impl std::error::Error for Failure {}

fn fail(detail: &'static str, code: i32) -> Error {
	Error::Encoder(Box::new(Failure(detail, code)))
}
