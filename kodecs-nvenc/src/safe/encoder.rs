//! The [`Encoder`] is the main entrypoint for the Encoder API.
//!
//! The [`Encoder`] provides a slightly higher-level abstraction over the
//! encoder API. This module also defines builders for some of the parameter
//! structs used by the interface.

use crate::LoadError;
use std::{any::Any, ffi::c_void, ptr, sync::Arc};

use cudarc::driver::CudaContext;

use super::{
	api::{self, EncodeAPI},
	result::{EncodeError, ErrorKind, StatusExt},
	session::Session,
};
use crate::sys::nvEncodeAPI::{
	GUID, NVENCAPI_VERSION, NV_ENC_BUFFER_FORMAT, NV_ENC_CONFIG, NV_ENC_CONFIG_VER, NV_ENC_DEVICE_TYPE,
	NV_ENC_INITIALIZE_PARAMS, NV_ENC_INITIALIZE_PARAMS_VER, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
	NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER, NV_ENC_PRESET_CONFIG, NV_ENC_PRESET_CONFIG_VER, NV_ENC_TUNING_INFO,
};

/// Entrypoint for the Encoder API.
///
/// The general usage follows these steps:
/// 1. Initialize the encoder.
/// 2. Set up the desired encoding parameters.
/// 3. Allocate or register input and output buffers.
/// 4. Copy frames to input buffers, encode, and read out of output bitstream.
/// 5. Close the encoding session and clean up.
///
/// With this wrapper cleanup is performed automatically.
///
/// Once the configuration is completed, a session should be initialized with
/// [`Encoder::start_session`] to get a [`Session`].
/// This type has further function to create input and output buffers
/// and encode pictures.
///
/// See [NVIDIA Video Codec SDK - Video Encoder API Programming Guide](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html).
#[derive(Debug)]
pub struct Encoder {
	pub(crate) ptr: *mut c_void,
	pub(crate) api: &'static EncodeAPI,
	// Keeps the encode device (the CUDA context) alive until the encoder is destroyed.
	pub(crate) _device: Arc<dyn Any>,
}

/// The client must flush the encoder before freeing any resources.
/// Do this by sending an EOS encode frame.
/// (This is also done automatically when [`Session`] is dropped.).
///
/// Sending an EOS frame might still generate data, so if you care
/// about this you should send an EOS frame yourself.
///
/// The client must free all the input and output resources before
/// destroying the encoder.
impl Drop for Encoder {
	fn drop(&mut self) {
		let _ = unsafe { (self.api.destroy_encoder)(self.ptr) }.result(self);
	}
}

impl Encoder {
	/// Load and validate the NVIDIA encode driver API.
	///
	/// # Errors
	///
	/// Returns an error when the driver library or an entry point is missing,
	/// the driver is too old, or API initialization fails.
	pub fn load() -> Result<(), LoadError> {
		api::get().map(|_| ())
	}

	/// Create an [`Encoder`] with CUDA as the encode device.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#cuda).
	///
	/// # Errors
	///
	/// Returns an error if the NVENC library or a required entry point is
	/// unavailable, the NVIDIA driver is too old, or the encode device is
	/// unsupported or invalid.
	///
	/// # Examples
	///
	/// ```no_run
	/// # use cudarc::driver::CudaContext;
	/// # use kodecs_nvenc::Encoder;
	/// let cuda_ctx = CudaContext::new(0).unwrap();
	/// let encoder = Encoder::initialize_with_cuda(cuda_ctx).unwrap();
	/// ```
	pub fn initialize_with_cuda(cuda_ctx: Arc<CudaContext>) -> Result<Self, LoadError> {
		let api = api::get()?;
		let mut session_params = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
			version: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER,
			deviceType: NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_CUDA,
			apiVersion: NVENCAPI_VERSION,
			// Pass the CUDA Context as the device.
			// valid casting since CUcontext is a *mut
			device: cuda_ctx.cu_ctx().cast::<c_void>(),
			..Default::default()
		};
		let encoder = open_session(
			|encoder| unsafe { (api.open_encode_session_ex)(&mut session_params, encoder) }.result_without_string(),
			|encoder| unsafe { (api.destroy_encoder)(encoder) }.result_without_string(),
		)?;

		Ok(Self {
			ptr: encoder,
			api,
			_device: cuda_ctx,
		})
	}

	/// Get the preset config struct from the given codec GUID, preset GUID,
	/// and tuning info.
	///
	/// You should use this function to generate a preset config for the
	/// encoder session if you want to modify the preset further.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#selecting-encoder-preset-configuration)
	///
	/// # Errors
	///
	/// Could error if `encode_guid` or `preset_guid` is invalid,
	/// if `tuning_info` is set to
	/// [`NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_UNDEFINED`] or
	/// [`NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_COUNT`],
	/// or if we run out of memory.
	///
	/// # Examples
	///
	/// ```no_run
	/// # use cudarc::driver::CudaContext;
	/// # use kodecs_nvenc::{
	/// #     sys::nvEncodeAPI::{
	/// #         NV_ENC_CODEC_H264_GUID,
	/// #         NV_ENC_PRESET_P1_GUID,
	/// #         NV_ENC_TUNING_INFO,
	/// #     },
	/// #     Encoder,
	/// # };
	/// # let cuda_ctx = CudaContext::new(0).unwrap();
	/// let encoder = Encoder::initialize_with_cuda(cuda_ctx).unwrap();
	///
	/// // Create the preset config.
	/// let _preset_config = encoder
	///     .get_preset_config(
	///         NV_ENC_CODEC_H264_GUID,
	///         NV_ENC_PRESET_P1_GUID,
	///         NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
	///     )
	///     .unwrap();
	/// ```
	pub fn get_preset_config(
		&self,
		encode_guid: GUID,
		preset_guid: GUID,
		tuning_info: NV_ENC_TUNING_INFO,
	) -> Result<NV_ENC_PRESET_CONFIG, EncodeError> {
		let mut preset_config = NV_ENC_PRESET_CONFIG {
			version: NV_ENC_PRESET_CONFIG_VER,
			presetCfg: NV_ENC_CONFIG {
				version: NV_ENC_CONFIG_VER,
				..Default::default()
			},
			..Default::default()
		};
		unsafe {
			(self.api.get_encode_preset_config_ex)(self.ptr, encode_guid, preset_guid, tuning_info, &mut preset_config)
		}
		.result(self)?;
		Ok(preset_config)
	}

	/// Initialize an encoder session with the given configuration.
	///
	/// Refuses lookahead and B-frames, including those a preset selects when no config is given.
	///
	/// You must do this before you can encode a picture.
	/// You should use the [`EncoderInitParams`] builder
	/// via [`EncoderInitParams::new`].
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#initializing-the-hardware-encoder-session).
	///
	/// # Errors
	///
	/// Could error if the `initialize_params` are invalid
	/// or if we run out of memory.
	/// Lookahead (`enableLookahead` or `enableExtLookahead`) and B-frames
	/// (`frameIntervalP` greater than 1) return [`ErrorKind::InvalidParam`].
	///
	/// See [`Session::encode_picture`] for a complete encoding example.
	pub fn start_session(
		self,
		buffer_format: NV_ENC_BUFFER_FORMAT,
		mut initialize_params: EncoderInitParams,
	) -> Result<Session, EncodeError> {
		// Refuse before initialize. A held frame comes back as need-more-input,
		// and the session cannot return its output (see `Session::encode_picture`).
		let reason = match initialize_params.config.as_deref() {
			Some(config) => held_output_reason(config),
			// No config: the driver applies the preset, so those are the settings.
			None => {
				let preset = self.get_preset_config(
					initialize_params.param.encodeGUID,
					initialize_params.param.presetGUID,
					initialize_params.param.tuningInfo,
				)?;
				held_output_reason(&preset.presetCfg)
			}
		};
		if let Some(reason) = reason {
			return Err(EncodeError::new(ErrorKind::InvalidParam, Some(reason.into())));
		}

		let mut config = initialize_params.config.take();
		initialize_params.param.encodeConfig = config.as_deref_mut().map_or(std::ptr::null_mut(), std::ptr::from_mut);
		let initialize_params = &mut initialize_params.param;
		let width = initialize_params.encodeWidth;
		let height = initialize_params.encodeHeight;
		unsafe { (self.api.initialize_encoder)(self.ptr, initialize_params) }.result(&self)?;

		// The box keeps its address when the session moves and remains owned for
		// reconfiguration, so `init.encodeConfig` never points into caller storage.
		let mut init = *initialize_params;
		init.encodeConfig = match config.as_mut() {
			Some(config) => std::ptr::from_mut::<NV_ENC_CONFIG>(&mut **config),
			None => std::ptr::null_mut(),
		};

		let encoder = std::rc::Rc::new(self);
		Ok(Session {
			state: super::session::Active::new(std::rc::Rc::clone(&encoder)),
			inner: Box::new(super::session::SessionInner {
				encoder,
				width,
				height,
				buffer_format,
				init,
				config,
			}),
		})
	}
}

/// Why `config` would make NVENC hold output until a later submission.
fn held_output_reason(config: &NV_ENC_CONFIG) -> Option<&'static str> {
	if config.rcParams.enableLookahead() != 0 || config.rcParams.enableExtLookahead() != 0 {
		Some("lookahead holds frames, which this session cannot return")
	} else if config.frameIntervalP > 1 {
		Some("B-frames hold frames, which this session cannot return")
	} else {
		None
	}
}

/// Open an encode session, destroying whatever a failed open left behind as
/// NVENC requires. A failed destroy is attached to the open error, not
/// reported in its place.
fn open_session(
	open: impl FnOnce(&mut *mut c_void) -> Result<(), EncodeError>,
	destroy: impl FnOnce(*mut c_void) -> Result<(), EncodeError>,
) -> Result<*mut c_void, EncodeError> {
	let mut encoder = ptr::null_mut();
	let Err(primary) = open(&mut encoder) else {
		return Ok(encoder);
	};
	if encoder.is_null() {
		return Err(primary);
	}
	match destroy(encoder) {
		Ok(()) => Err(primary),
		Err(cleanup) => Err(primary.with_cleanup(cleanup)),
	}
}

/// A safe wrapper for [`NV_ENC_INITIALIZE_PARAMS`], which is the encoder
/// initialize parameter.
pub struct EncoderInitParams {
	param: NV_ENC_INITIALIZE_PARAMS,
	config: Option<Box<NV_ENC_CONFIG>>,
}

impl std::fmt::Debug for EncoderInitParams {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("EncoderInitParams")
			.field("width", &self.param.encodeWidth)
			.field("height", &self.param.encodeHeight)
			.field("has_config", &self.config.is_some())
			.finish_non_exhaustive()
	}
}

impl EncoderInitParams {
	/// Create a new builder for [`EncoderInitParams`], which is a wrapper for
	/// [`NV_ENC_INITIALIZE_PARAMS`].
	#[must_use]
	pub fn new(encode_guid: GUID, width: u32, height: u32) -> Self {
		let param = NV_ENC_INITIALIZE_PARAMS {
			version: NV_ENC_INITIALIZE_PARAMS_VER,
			encodeGUID: encode_guid,
			encodeWidth: width,
			encodeHeight: height,
			..Default::default()
		};
		Self { param, config: None }
	}

	/// Specifies the preset for encoding. If the preset GUID is set then
	/// the preset configuration will be applied before any other parameter.
	pub fn preset_guid(&mut self, preset_guid: GUID) -> &mut Self {
		self.param.presetGUID = preset_guid;
		self
	}

	/// Tuning Info of NVENC encoding(`tuning_info` is not applicable to H264
	/// and HEVC meonly mode).
	pub fn tuning_info(&mut self, tuning_info: NV_ENC_TUNING_INFO) -> &mut Self {
		self.param.tuningInfo = tuning_info;
		self
	}

	/// Specifies the advanced codec specific structure. If client has sent a
	/// valid codec config structure, it will override parameters set by the
	/// [`EncoderInitParams::preset_guid`].
	///
	/// The client can query the interface for codec-specific parameters
	/// using [`Encoder::get_preset_config`](super::encoder::Encoder::get_preset_config).
	/// It can then modify (if required) some of the codec config parameters and
	/// send down a custom config structure using this method. Even in this
	/// case the client is recommended to pass the same preset GUID it has
	/// used to get the config.
	///
	/// # Safety
	///
	/// Any pointers embedded in `encode_config` must remain valid until the
	/// encoder session is dropped. Prefer a config returned by
	/// [`Encoder::get_preset_config`], whose reserved pointers are null.
	pub unsafe fn encode_config(&mut self, encode_config: NV_ENC_CONFIG) -> &mut Self {
		self.config = Some(Box::new(encode_config));
		self
	}

	/// Specifies the framerate in frames per second as a fraction
	/// `numerator / denominator`.
	pub fn framerate(&mut self, numerator: u32, denominator: u32) -> &mut Self {
		self.param.frameRateNum = numerator;
		self.param.frameRateDen = denominator;
		self
	}

	/// Enable the Picture Type Decision to be taken by the
	/// `NvEncodeAPI` interface.
	pub fn enable_picture_type_decision(&mut self) -> &mut Self {
		self.param.enablePTD = 1;
		self
	}
}

#[cfg(test)]
mod tests {
	use std::cell::RefCell;

	use super::*;
	use crate::safe::result::ErrorKind;

	fn handle() -> *mut c_void {
		ptr::NonNull::<u8>::dangling().as_ptr().cast()
	}

	fn fail(kind: ErrorKind) -> Result<(), EncodeError> {
		Err(EncodeError::new(kind, None))
	}

	#[test]
	fn failed_open_destroys_the_partial_session() {
		let destroyed = RefCell::new(Vec::new());
		let error = open_session(
			|encoder| {
				*encoder = handle();
				fail(ErrorKind::InvalidVersion)
			},
			|encoder| {
				destroyed.borrow_mut().push(encoder);
				Ok(())
			},
		)
		.expect_err("open failed");
		assert_eq!(error.kind(), ErrorKind::InvalidVersion);
		assert!(error.cleanup().is_none());
		assert_eq!(*destroyed.borrow(), [handle()]);
	}

	#[test]
	fn failed_destroy_keeps_the_open_error() {
		let error = open_session(
			|encoder| {
				*encoder = handle();
				fail(ErrorKind::NoEncodeDevice)
			},
			|_| fail(ErrorKind::InvalidPtr),
		)
		.expect_err("open failed");
		assert_eq!(error.kind(), ErrorKind::NoEncodeDevice);
		assert_eq!(error.cleanup().map(EncodeError::kind), Some(ErrorKind::InvalidPtr));
	}

	#[test]
	fn failed_open_without_a_handle_destroys_nothing() {
		let error = open_session(|_| fail(ErrorKind::OutOfMemory), |_| panic!("destroyed a null session"))
			.expect_err("open failed");
		assert_eq!(error.kind(), ErrorKind::OutOfMemory);
	}

	#[test]
	fn lookahead_and_b_frames_hold_output() {
		let mut config = NV_ENC_CONFIG::default();
		assert_eq!(held_output_reason(&config), None);

		config.frameIntervalP = 1;
		assert_eq!(held_output_reason(&config), None);

		config.rcParams.set_enableLookahead(1);
		assert!(held_output_reason(&config).is_some());
		config.rcParams.set_enableLookahead(0);

		config.rcParams.set_enableExtLookahead(1);
		assert!(held_output_reason(&config).is_some());
		config.rcParams.set_enableExtLookahead(0);

		config.frameIntervalP = 2;
		assert!(held_output_reason(&config).is_some());
		config.frameIntervalP = 0;
		assert_eq!(held_output_reason(&config), None);
	}

	#[test]
	fn successful_open_destroys_nothing() {
		let encoder = open_session(
			|encoder| {
				*encoder = handle();
				Ok(())
			},
			|_| panic!("destroyed a live session"),
		)
		.unwrap();
		assert_eq!(encoder, handle());
	}
}
