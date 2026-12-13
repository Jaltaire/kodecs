//! Defines [`Session`] which represents an ongoing encoder session.
//!
//! You need to start a session using [`Encoder::start_session`] before
//! you can initialize input or output buffers, and before you can encode
//! frames. The [`Session`] also stores some information such as the encode
//! width and height so that you do not have to keep repeating it each time.

use std::{error::Error, fmt, fmt::Debug, rc::Rc};

use super::{
	buffer::sealed::HeldPicture,
	encoder::Encoder,
	result::{EncodeError, ErrorKind, StatusExt},
};
use crate::{
	sys::nvEncodeAPI::{
		NV_ENC_BUFFER_FORMAT, NV_ENC_CONFIG, NV_ENC_INITIALIZE_PARAMS, NV_ENC_PARAMS_RC_MODE, NV_ENC_PIC_FLAGS,
		NV_ENC_PIC_PARAMS, NV_ENC_PIC_PARAMS_VER, NV_ENC_PIC_STRUCT, NV_ENC_PIC_TYPE, NV_ENC_RECONFIGURE_PARAMS,
		NV_ENC_RECONFIGURE_PARAMS_VER,
	},
	Bitstream, EncoderInput,
};

mod sealed {
	pub trait Sealed {}
}

/// Marker trait for the lifecycle state of a [`Session`].
///
/// The states form a one-way transition:
/// - [`Active`]: accepts frames via [`Session::encode_picture`] and sends EOS on drop.
/// - [`Ended`]: entered once [`Session::end_of_stream`] succeeds; takes no further frames.
pub trait SessionState: sealed::Sealed {}

/// An active [`Session`] that accepts frames and flushes with EOS on drop.
pub struct Active {
	/// Present until [`Session::end_of_stream`] succeeds, so drop sends EOS at most once.
	eos: Option<Rc<Encoder>>,
	/// The picture the driver accepted without producing output, if any. Only
	/// an accepted EOS proves it is done with its buffers, so they are released
	/// after one and abandoned otherwise.
	held: Option<Box<HeldPicture>>,
}

impl Active {
	pub(crate) fn new(encoder: Rc<Encoder>) -> Self {
		Self {
			eos: Some(encoder),
			held: None,
		}
	}

	/// Called once the driver accepted EOS: the held buffers drop with `self`.
	fn disarm(mut self) {
		self.eos = None;
	}
}

impl Drop for Active {
	fn drop(&mut self) {
		if let Some(encoder) = self.eos.take() {
			if let (Err(_), Some(held)) = (send_eos(&encoder), self.held.take()) {
				held.abandon();
			}
		}
	}
}

impl sealed::Sealed for Active {}
impl SessionState for Active {}

/// A [`Session`] after [`Session::end_of_stream`] has been accepted by the driver.
///
/// The encoder takes no further pictures in this state, so `encode_picture`,
/// `reconfigure`, and `end_of_stream` are unavailable at compile time.
#[derive(Debug)]
pub struct Ended;

impl sealed::Sealed for Ended {}
impl SessionState for Ended {}

/// Send an EOS notification to flush `encoder`.
fn send_eos(encoder: &Encoder) -> Result<(), EncodeError> {
	let mut encode_pic_params = NV_ENC_PIC_PARAMS {
		version: NV_ENC_PIC_PARAMS_VER,
		encodePicFlags: NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_EOS as u32,
		..Default::default()
	};
	unsafe { (encoder.api.encode_picture)(encoder.ptr, &mut encode_pic_params) }.result(encoder)
}

/// An encoding session to create input/output buffers and encode frames.
///
/// You need to call [`Encoder::start_session`] before you can
/// encode frames using the session. While [`Active`], dropping the session
/// automatically sends an empty EOS frame to flush the encoder. Calling
/// [`Session::end_of_stream`] transitions the session to [`Ended`], making
/// further submissions a compile-time error.
///
/// The driver session is not thread-safe, so a `Session` cannot leave its
/// thread, and submitting to it takes `&mut self`:
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::Session>();
/// ```
pub struct Session<S: SessionState = Active> {
	pub(crate) state: S,
	pub(crate) inner: Box<SessionInner>,
}

pub(crate) struct SessionInner {
	pub(crate) encoder: Rc<Encoder>,
	pub(crate) width: u32,
	pub(crate) height: u32,
	pub(crate) buffer_format: NV_ENC_BUFFER_FORMAT,

	/// The parameters the session was initialized with, retained so
	/// [`Session::reconfigure`] can resubmit them with one field
	/// changed: `NvEncReconfigureEncoder` takes the *whole* init params, not a
	/// delta.
	pub(crate) init: NV_ENC_INITIALIZE_PARAMS,

	/// The encode config `init.encodeConfig` points at, taken from the
	/// `EncoderInitParams`. Boxed so the pointer survives moving the `Session`.
	/// Never modified: every retune scales a copy of it, so integer truncation
	/// never compounds across calls. `None` when the caller supplied no config
	/// (NVENC then uses preset defaults, which we can't resubmit because we
	/// never saw them).
	pub(crate) config: Option<Box<NV_ENC_CONFIG>>,
}

// Hand-written because the retained bindgen params are plain C structs with no
// `Debug`, and dumping hundreds of codec fields would drown the useful ones.
impl<S: SessionState> Debug for Session<S> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Session")
			.field("encoder", &self.inner.encoder)
			.field("width", &self.inner.width)
			.field("height", &self.inner.height)
			.field("buffer_format", &self.inner.buffer_format)
			.finish_non_exhaustive()
	}
}

impl Session<Active> {
	/// Change the bitrate (bits per second) the running session is held to, taking
	/// effect from roughly the next frame: the peak of a VBR config that set one,
	/// else the average (CBR ignores the peak). The other rates and the VBV the
	/// config set keep the ratio to it they started the session with.
	///
	/// The encoder keeps running: no IDR is forced and no state is reset, so
	/// this is safe to call as often as a congestion controller updates. That is
	/// the point of the narrow signature. `NvEncReconfigureEncoder` can also
	/// change the resolution and reset the encoder, but those need a new session
	/// (the width/height this `Session` caches would go stale) and would emit
	/// exactly the keyframe burst a congested link cannot absorb.
	///
	/// # Errors
	///
	/// Returns [`ErrorKind::InvalidParam`] when the session was started without
	/// an encode config, since there is then no config to resubmit, when
	/// `bitrate` is zero, or when a nonzero rate or VBV would scale to zero or
	/// overflow.
	/// Otherwise returns whatever `NvEncReconfigureEncoder` reports, e.g.
	/// [`ErrorKind::UnsupportedParam`] if the driver rejects the rate change.
	/// After an error the driver keeps its last accepted rate settings.
	pub fn reconfigure(&mut self, bitrate: u32) -> Result<(), EncodeError> {
		let Some(config) = self.inner.config.as_mut() else {
			return Err(EncodeError::new(
				ErrorKind::InvalidParam,
				Some("session was started without an encode config to reconfigure".into()),
			));
		};
		debug_assert_eq!(
			self.inner.init.encodeConfig,
			std::ptr::from_mut::<NV_ENC_CONFIG>(&mut **config),
			"init.encodeConfig must point at our owned copy, not the caller's dead one"
		);

		let encoder = &self.inner.encoder;
		retune(&self.inner.init, config, bitrate, |params| {
			unsafe { (encoder.api.reconfigure_encoder)(encoder.ptr, params) }.result(encoder)
		})
	}

	/// Encode a frame.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#submitting-input-frame-for-encoding).
	///
	/// # Errors
	///
	/// Could error if the encode picture parameters were invalid or otherwise
	/// incorrect, or if we run out memory.
	///
	/// A refused picture hands both buffers back in [`Rejected`], so the caller
	/// can retry after [`ErrorKind::EncoderBusy`](super::ErrorKind::EncoderBusy)
	/// without recreating them. Once [`end_of_stream`](Self::end_of_stream)
	/// succeeds, the session transitions to [`Session<Ended>`](Ended) and this
	/// method is no longer available.
	///
	/// Returns `Ok(None)` when the driver accepted the picture but needs more
	/// input before it produces output (`NV_ENC_ERR_NEED_MORE_INPUT`). That
	/// output is lost: NVENC returns outputs in submission order, which the
	/// session cannot do for one it never locks, so every later picture is
	/// refused with [`ErrorKind::InvalidCall`](super::ErrorKind::InvalidCall)
	/// and the stream must restart in a new session. The driver still owns
	/// both buffers, so the session keeps them until the driver accepts end of
	/// stream: it then destroys them, or unmaps a
	/// [`MappedResource`](super::MappedResource) input so its registration can
	/// map again. The session shares ownership of a held mapping's
	/// registration, so if the caller drops the
	/// [`RegisteredResource`](super::RegisteredResource) first, the session
	/// unregisters it and releases its owner. [`Encoder::start_session`] refuses lookahead and B-frames,
	/// which are what make the driver hold a frame.
	///
	/// Safe code cannot release the input while it is in flight because the
	/// submission owns it:
	///
	/// ```compile_fail,E0382
	/// # use kodecs_nvenc::{Bitstream, Buffer, EncodePictureParams, Session};
	/// fn submit(session: &mut Session, input: Buffer, output: Bitstream) {
	///     let pending = session.encode_picture(input, output, EncodePictureParams::default()).unwrap();
	///     drop(input);
	///     drop(pending);
	/// }
	/// ```
	///
	/// There is one recoverable error:
	/// - If this returns an error with
	///   [`ErrorKind::EncoderBusy`](super::ErrorKind::EncoderBusy) then you
	///   should retry after a few milliseconds.
	///
	/// # Examples
	///
	/// Encode one NV12 frame on a Linux CUDA device that supports H.264 NVENC.
	///
	/// ```no_run
	/// use cudarc::driver::CudaContext;
	/// use kodecs_nvenc::{
	///     Encoder, EncoderInitParams, EncodePictureParams,
	///     sys::nvEncodeAPI::{
	///         NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12,
	///         NV_ENC_CODEC_H264_GUID, NV_ENC_PRESET_P1_GUID,
	///         NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_LOW_LATENCY,
	///     },
	/// };
	///
	/// const WIDTH: usize = 320;
	/// const HEIGHT: usize = 240;
	/// Encoder::load()?;
	/// let cuda = CudaContext::new(0).map_err(|error| format!("CUDA device 0: {error:?}"))?;
	/// let encoder = Encoder::initialize_with_cuda(cuda)?;
	/// let codec = NV_ENC_CODEC_H264_GUID;
	/// let preset = NV_ENC_PRESET_P1_GUID;
	/// let tuning = NV_ENC_TUNING_INFO_LOW_LATENCY;
	/// let mut config = encoder.get_preset_config(codec, preset, tuning)?.presetCfg;
	/// // Synchronous completion needs each submission to produce its own output.
	/// config.frameIntervalP = 1;
	/// config.rcParams.set_enableLookahead(0);
	/// config.rcParams.set_enableExtLookahead(0);
	/// let mut init = EncoderInitParams::new(codec, WIDTH as u32, HEIGHT as u32);
	/// init.preset_guid(preset).tuning_info(tuning).framerate(30, 1)
	///     .enable_picture_type_decision();
	/// // SAFETY: the preset configuration contains no borrowed extension pointers.
	/// unsafe { init.encode_config(config) };
	/// let mut session = encoder.start_session(NV_ENC_BUFFER_FORMAT_NV12, init)?;
	/// let mut input = session.create_input_buffer()?;
	/// let output = session.create_output_bitstream()?;
	/// {
	///     let mut lock = input.lock()?;
	///     let pitch = lock.pitch() as usize;
	///     // NV12: HEIGHT pitched luma rows followed by HEIGHT / 2 pitched chroma rows.
	///     lock.write_rows(0, pitch, &vec![16; WIDTH * HEIGHT], WIDTH, HEIGHT)?;
	///     lock.write_rows(pitch * HEIGHT, pitch, &vec![128; WIDTH * (HEIGHT / 2)], WIDTH, HEIGHT / 2)?;
	/// }
	/// let submission = session
	///     .encode_picture(input, output, EncodePictureParams::default())?
	///     .ok_or("the driver held a low-latency frame")?;
	/// let (data, _picture_type, _input, _output) = submission.finish()?;
	/// assert!(!data.is_empty());
	/// # Ok::<(), Box<dyn std::error::Error>>(())
	/// ```
	pub fn encode_picture<I: EncoderInput>(
		&mut self,
		mut input_buffer: I,
		output_bitstream: Bitstream,
		params: EncodePictureParams,
	) -> Result<Option<Submission<I>>, Rejected<I>> {
		let reject = |error, input, output| Rejected { error, input, output };
		if self.state.held.is_some() {
			// NVENC hands outputs back in submission order, and the held one can never be locked.
			let error = EncodeError::new(
				ErrorKind::InvalidCall,
				Some("an earlier picture is held for more input; end the stream and start a new session".into()),
			);
			return Err(reject(error, input_buffer, output_bitstream));
		}
		if !same_session(input_buffer.encoder(), &output_bitstream.encoder, &self.inner.encoder) {
			let error = EncodeError::new(
				ErrorKind::InvalidParam,
				Some("input and output must belong to this session".into()),
			);
			return Err(reject(error, input_buffer, output_bitstream));
		}
		let mut encode_pic_params = NV_ENC_PIC_PARAMS {
			version: NV_ENC_PIC_PARAMS_VER,
			inputWidth: self.inner.width,
			inputHeight: self.inner.height,
			inputPitch: input_buffer.pitch(),
			inputBuffer: input_buffer.handle(),
			outputBitstream: output_bitstream.ptr,
			bufferFmt: self.inner.buffer_format,
			pictureStruct: NV_ENC_PIC_STRUCT::NV_ENC_PIC_STRUCT_FRAME,
			inputTimeStamp: params.input_timestamp,
			// Force an IDR at this frame regardless of the encoder's own GOP /
			// picture-type decision. Unlike `pictureType` (honored only when
			// picture-type decision is disabled), `NV_ENC_PIC_FLAG_FORCEIDR`
			// applies with it enabled, which is how you request an out-of-cadence
			// keyframe.
			encodePicFlags: if params.force_idr {
				NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR as u32
			} else {
				0
			},
			..Default::default()
		};
		let result = unsafe { (self.inner.encoder.api.encode_picture)(self.inner.encoder.ptr, &mut encode_pic_params) }
			.result(&self.inner.encoder);
		match result {
			Ok(()) => Ok(Some(Submission::new(input_buffer, output_bitstream))),
			// Accepted, but its output is not ready to lock, so the driver keeps
			// using both buffers.
			Err(error) if error.kind() == ErrorKind::NeedMoreInput => {
				self.state.held = Some(Box::new(HeldPicture {
					input: input_buffer.hold(),
					output: output_bitstream,
				}));
				Ok(None)
			}
			Err(error) => Err(reject(error, input_buffer, output_bitstream)),
		}
	}

	/// Send an EOS notification to flush the encoder and transition to [`Ended`].
	///
	/// This function is called automatically on drop, but if you wish to observe
	/// driver errors when flushing, call it yourself. Once accepted, the session
	/// moves to `Session<Ended>`, making further submissions or a second EOS call
	/// a compile-time error:
	///
	/// ```compile_fail,E0599
	/// # use kodecs_nvenc::{Bitstream, Buffer, EncodePictureParams, Ended, Session};
	/// fn after_eos(mut session: Session<Ended>, input: Buffer, output: Bitstream) {
	///     let _ = session.encode_picture(input, output, EncodePictureParams::default());
	/// }
	/// ```
	///
	/// ```compile_fail,E0599
	/// # use kodecs_nvenc::{Ended, Session};
	/// fn double_eos(session: Session<Ended>) {
	///     let _ = session.end_of_stream();
	/// }
	/// ```
	///
	/// # Errors
	///
	/// Returns the error together with the still-[`Active`] session when EOS is
	/// refused (for instance [`ErrorKind::EncoderBusy`](super::ErrorKind::EncoderBusy)),
	/// so the caller can retry without losing the session.
	pub fn end_of_stream(self) -> Result<Session<Ended>, (EncodeError, Self)> {
		if let Err(error) = send_eos(&self.inner.encoder) {
			return Err((error, self));
		}
		let Self { state, inner } = self;
		// Only after the driver accepts EOS: drop no longer needs to send it.
		state.disarm();
		Ok(Session { state: Ended, inner })
	}
}

/// A picture [`Session::encode_picture`] refused, with the buffers it was given:
/// the driver never took them, so they are free to reuse.
#[derive(Debug)]
pub struct Rejected<I> {
	/// Why the picture was refused.
	pub error: EncodeError,
	/// The input, untouched by the driver.
	pub input: I,
	/// The output, untouched by the driver.
	pub output: Bitstream,
}

impl<I> fmt::Display for Rejected<I> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(&self.error, f)
	}
}

impl<I: Debug> Error for Rejected<I> {
	fn source(&self) -> Option<&(dyn Error + 'static)> {
		Some(&self.error)
	}
}

/// Optional parameters for [`Session::encode_picture`].
#[derive(Debug, Default)]
pub struct EncodePictureParams {
	/// Opaque data used for identifying the corresponding encoded frame
	pub input_timestamp: u64,
	/// Force this frame to be an IDR (`NV_ENC_PIC_FLAG_FORCEIDR`). Works with
	/// picture-type decision enabled, so it is the way to request an
	/// out-of-cadence keyframe.
	pub force_idr: bool,
}

/// Resources retained until NVENC has completed a submitted picture.
#[derive(Debug)]
#[must_use = "dropping a submission waits for completion before releasing its resources"]
pub struct Submission<I> {
	pending: Pending<SdkDriver<I>>,
}

impl<I> Submission<I> {
	fn new(input: I, output: Bitstream) -> Self
	where
		I: EncoderInput,
	{
		let driver = SdkDriver {
			abandon_input: I::abandon,
		};
		Self {
			pending: Pending::new(driver, input, output),
		}
	}

	/// Return the encoded bytes, picture type, input buffer, and output bitstream after completion.
	///
	/// # Errors
	///
	/// Returns the driver's error when the output cannot be locked. Both
	/// buffers are then abandoned, since the driver may still be using them.
	pub fn finish(mut self) -> Result<(Vec<u8>, NV_ENC_PIC_TYPE, I, Bitstream), EncodeError> {
		self.pending.finish()
	}
}

fn same_session<T>(input: &Rc<T>, output: &Rc<T>, session: &Rc<T>) -> bool {
	Rc::ptr_eq(input, session) && Rc::ptr_eq(output, session)
}

/// Submit a copy of the session's starting `config` retuned to `bitrate`.
fn retune(
	init: &NV_ENC_INITIALIZE_PARAMS,
	config: &NV_ENC_CONFIG,
	bitrate: u32,
	submit: impl FnOnce(&mut NV_ENC_RECONFIGURE_PARAMS) -> Result<(), EncodeError>,
) -> Result<(), EncodeError> {
	let invalid = |reason: &str| EncodeError::new(ErrorKind::InvalidParam, Some(reason.into()));
	// A zero rate would also zero a proportional VBV.
	if bitrate == 0 {
		return Err(invalid("bitrate must be nonzero"));
	}

	let mut candidate = *config;
	let start = &config.rcParams;
	let rc = &mut candidate.rcParams;
	// The rate the session is held to: the peak of a VBR session that sets one,
	// else the average (CBR ignores the peak). Every other rate the caller set
	// keeps its starting ratio to it, so a VBV sized to one frame at open stays
	// one frame, and an average below the peak stays the same share of it. Left
	// alone, a VBV would loosen the keyframe cap as the bitrate falls, right when
	// the link can least afford it.
	let peaked = start.rateControlMode == NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_VBR && start.maxBitRate != 0;
	let basis = match peaked {
		true => start.maxBitRate,
		false => start.averageBitRate,
	};
	if basis == 0 {
		// Nothing set at start, so there is nothing to keep in proportion.
		rc.averageBitRate = bitrate;
	} else {
		let scale = |v: u32| {
			let scaled = u64::from(v) * u64::from(bitrate) / u64::from(basis);
			// The driver would read a nonzero rate rounded to zero as unset.
			if v != 0 && scaled == 0 {
				return Err(invalid("a scaled rate or VBV must be nonzero"));
			}
			u32::try_from(scaled).map_err(|_| invalid("a scaled rate or VBV exceeds u32"))
		};
		rc.averageBitRate = scale(start.averageBitRate)?;
		if peaked {
			rc.maxBitRate = scale(start.maxBitRate)?;
		}
		rc.vbvBufferSize = scale(start.vbvBufferSize)?;
		rc.vbvInitialDelay = scale(start.vbvInitialDelay)?;
	}

	// NVENC copies the config during the call, so pointing it at the local
	// candidate is sound; `init` keeps pointing at the starting copy.
	let mut params = NV_ENC_RECONFIGURE_PARAMS {
		version: NV_ENC_RECONFIGURE_PARAMS_VER,
		reInitEncodeParams: NV_ENC_INITIALIZE_PARAMS {
			encodeConfig: &mut candidate,
			..*init
		},
		..unsafe { std::mem::zeroed() }
	};
	// Leave resetEncoder and forceIDR clear: retune in place, no keyframe.
	params.set_resetEncoder(0);
	params.set_forceIDR(0);

	submit(&mut params)
}

trait CompletionDriver {
	type Input;
	type Output;

	fn wait(&self, output: &mut Self::Output) -> Result<(Vec<u8>, NV_ENC_PIC_TYPE), EncodeError>;

	/// Give up both buffers after a failed wait.
	fn abandon(&self, input: Self::Input, output: Self::Output);
}

#[derive(Debug)]
struct SdkDriver<I> {
	// A function rather than an `EncoderInput` bound, which `Submission` would
	// have to repeat in its public signature.
	abandon_input: fn(I),
}

impl<I> CompletionDriver for SdkDriver<I> {
	type Input = I;
	type Output = Bitstream;

	fn wait(&self, output: &mut Self::Output) -> Result<(Vec<u8>, NV_ENC_PIC_TYPE), EncodeError> {
		let lock = output.lock()?;
		Ok((lock.data().to_vec(), lock.picture_type))
	}

	fn abandon(&self, input: I, output: Bitstream) {
		(self.abandon_input)(input);
		output.abandon();
	}
}

/// A finished submission's bitstream bytes, with its buffers handed back.
type Finished<D> = (
	Vec<u8>,
	NV_ENC_PIC_TYPE,
	<D as CompletionDriver>::Input,
	<D as CompletionDriver>::Output,
);

#[derive(Debug)]
struct Pending<D: CompletionDriver> {
	driver: D,
	/// `None` once finished or abandoned.
	buffers: Option<(D::Input, D::Output)>,
}

impl<D: CompletionDriver> Pending<D> {
	fn new(driver: D, input: D::Input, output: D::Output) -> Self {
		Self {
			driver,
			buffers: Some((input, output)),
		}
	}

	fn finish(&mut self) -> Result<Finished<D>, EncodeError> {
		let (input, mut output) = self.buffers.take().expect("submission buffers");
		// Wait without sending end-of-stream: flushing here would end the
		// session, while the caller may still submit further frames.
		match self.driver.wait(&mut output) {
			Ok((data, picture_type)) => Ok((data, picture_type, input, output)),
			Err(error) => {
				// A failed wait cannot prove the driver released either buffer, so
				// leak them rather than permit a use-after-free. Their encoder
				// reference still goes: a session left open at exit deadlocks the
				// driver's own exit handler, hanging the process.
				self.driver.abandon(input, output);
				Err(error)
			}
		}
	}
}

impl<D: CompletionDriver> Drop for Pending<D> {
	fn drop(&mut self) {
		if self.buffers.is_some() {
			let _ = self.finish();
		}
	}
}

#[cfg(test)]
mod test;
