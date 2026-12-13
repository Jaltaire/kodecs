//! A scripted NVENC function table, so the safe wrapper's driver calls can be
//! tested without an NVIDIA driver.

use std::{cell::RefCell, collections::VecDeque, ffi::c_void, ptr::NonNull, rc::Rc, sync::Arc};

use super::{api::EncodeAPI, encoder::Encoder};
use crate::sys::nvEncodeAPI::{
	GUID, NVENCSTATUS, NV_ENC_BUFFER_FORMAT, NV_ENC_CONFIG, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_INPUT_BUFFER,
	NV_ENC_INITIALIZE_PARAMS, NV_ENC_INPUT_PTR, NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_INPUT_BUFFER,
	NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, NV_ENC_OUTPUT_PTR, NV_ENC_PARAMS_RC_MODE,
	NV_ENC_PIC_FLAGS, NV_ENC_PIC_PARAMS, NV_ENC_PIC_TYPE, NV_ENC_PRESET_CONFIG, NV_ENC_RC_PARAMS,
	NV_ENC_RECONFIGURE_PARAMS, NV_ENC_REGISTERED_PTR, NV_ENC_REGISTER_RESOURCE, NV_ENC_TUNING_INFO,
};
use crate::{EncoderInitParams, Session};

/// What the scripted driver answers, and the calls it saw.
#[derive(Debug)]
pub(crate) struct Driver {
	/// Driver calls in order, such as `"encode"`, `"eos"`, or `"destroy_input"`.
	pub(crate) calls: Vec<&'static str>,
	/// Statuses for successive picture submissions; success once empty.
	pub(crate) encode: VecDeque<NVENCSTATUS>,
	/// The status an EOS submission returns.
	pub(crate) eos: NVENCSTATUS,
	/// The address and pitch an input buffer lock returns; `None` for a null address.
	pub(crate) input: Option<(NonNull<u8>, u32)>,
	/// The rate control of each reconfigure call.
	pub(crate) reconfigured: Vec<NV_ENC_RC_PARAMS>,
	/// The picture type an output lock reports.
	pub(crate) picture_type: NV_ENC_PIC_TYPE,
	/// The rate control mode a preset query reports.
	pub(crate) preset_rc_mode: NV_ENC_PARAMS_RC_MODE,
}

impl Default for Driver {
	fn default() -> Self {
		Self {
			calls: Vec::new(),
			encode: VecDeque::new(),
			eos: NVENCSTATUS::NV_ENC_SUCCESS,
			input: None,
			reconfigured: Vec::new(),
			picture_type: NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_P,
			preset_rc_mode: NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_CONSTQP,
		}
	}
}

thread_local! {
	static DRIVER: RefCell<Driver> = RefCell::new(Driver::default());
}

/// Read or script the current thread's driver.
pub(crate) fn driver<R>(f: impl FnOnce(&mut Driver) -> R) -> R {
	DRIVER.with(|driver| f(&mut driver.borrow_mut()))
}

fn call(name: &'static str) -> NVENCSTATUS {
	driver(|driver| driver.calls.push(name));
	NVENCSTATUS::NV_ENC_SUCCESS
}

/// A handle no test dereferences.
fn handle() -> *mut c_void {
	NonNull::<u8>::dangling().as_ptr().cast()
}

unsafe extern "C" fn open(_: *mut NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, _: *mut *mut c_void) -> NVENCSTATUS {
	call("open")
}

unsafe extern "C" fn initialize(_: *mut c_void, _: *mut NV_ENC_INITIALIZE_PARAMS) -> NVENCSTATUS {
	call("initialize")
}

unsafe extern "C" fn reconfigure(_: *mut c_void, params: *mut NV_ENC_RECONFIGURE_PARAMS) -> NVENCSTATUS {
	// SAFETY: the wrapper passes valid params pointing at a live config.
	let rc = unsafe { (*(*params).reInitEncodeParams.encodeConfig).rcParams };
	driver(|driver| driver.reconfigured.push(rc));
	call("reconfigure")
}

unsafe extern "C" fn destroy_encoder(_: *mut c_void) -> NVENCSTATUS {
	call("destroy_encoder")
}

unsafe extern "C" fn preset(
	_: *mut c_void,
	_: GUID,
	_: GUID,
	_: NV_ENC_TUNING_INFO,
	params: *mut NV_ENC_PRESET_CONFIG,
) -> NVENCSTATUS {
	let mode = driver(|driver| driver.preset_rc_mode);
	// SAFETY: the wrapper passes valid params.
	unsafe { (*params).presetCfg.rcParams.rateControlMode = mode };
	call("preset")
}

unsafe extern "C" fn create_input(_: *mut c_void, params: *mut NV_ENC_CREATE_INPUT_BUFFER) -> NVENCSTATUS {
	// SAFETY: the wrapper passes valid params.
	unsafe { (*params).inputBuffer = handle() };
	call("create_input")
}

unsafe extern "C" fn destroy_input(_: *mut c_void, _: NV_ENC_INPUT_PTR) -> NVENCSTATUS {
	call("destroy_input")
}

unsafe extern "C" fn lock_input(_: *mut c_void, params: *mut NV_ENC_LOCK_INPUT_BUFFER) -> NVENCSTATUS {
	let (data, pitch) =
		driver(|driver| driver.input).map_or((std::ptr::null_mut(), 0), |(data, pitch)| (data.as_ptr(), pitch));
	// SAFETY: the wrapper passes valid params.
	unsafe {
		(*params).bufferDataPtr = data.cast();
		(*params).pitch = pitch;
	}
	call("lock_input")
}

unsafe extern "C" fn unlock_input(_: *mut c_void, _: NV_ENC_INPUT_PTR) -> NVENCSTATUS {
	call("unlock_input")
}

unsafe extern "C" fn create_output(_: *mut c_void, params: *mut NV_ENC_CREATE_BITSTREAM_BUFFER) -> NVENCSTATUS {
	// SAFETY: the wrapper passes valid params.
	unsafe { (*params).bitstreamBuffer = handle() };
	call("create_output")
}

unsafe extern "C" fn destroy_output(_: *mut c_void, _: NV_ENC_OUTPUT_PTR) -> NVENCSTATUS {
	call("destroy_output")
}

unsafe extern "C" fn lock_output(_: *mut c_void, params: *mut NV_ENC_LOCK_BITSTREAM) -> NVENCSTATUS {
	let picture_type = driver(|driver| driver.picture_type);
	// SAFETY: the wrapper passes valid params. An empty output needs no address.
	unsafe { (*params).pictureType = picture_type };
	call("lock_output")
}

unsafe extern "C" fn unlock_output(_: *mut c_void, _: NV_ENC_OUTPUT_PTR) -> NVENCSTATUS {
	call("unlock_output")
}

unsafe extern "C" fn map(_: *mut c_void, _: *mut NV_ENC_MAP_INPUT_RESOURCE) -> NVENCSTATUS {
	call("map")
}

unsafe extern "C" fn unmap(_: *mut c_void, _: NV_ENC_INPUT_PTR) -> NVENCSTATUS {
	call("unmap")
}

unsafe extern "C" fn register(_: *mut c_void, _: *mut NV_ENC_REGISTER_RESOURCE) -> NVENCSTATUS {
	call("register")
}

unsafe extern "C" fn unregister(_: *mut c_void, _: NV_ENC_REGISTERED_PTR) -> NVENCSTATUS {
	call("unregister")
}

unsafe extern "C" fn encode(_: *mut c_void, params: *mut NV_ENC_PIC_PARAMS) -> NVENCSTATUS {
	// SAFETY: the wrapper passes valid params.
	let eos = unsafe { (*params).encodePicFlags } & NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_EOS.0 != 0;
	let status = driver(|driver| match eos {
		true => driver.eos,
		false => driver.encode.pop_front().unwrap_or(NVENCSTATUS::NV_ENC_SUCCESS),
	});
	call(if eos { "eos" } else { "encode" });
	status
}

unsafe extern "C" fn last_error(_: *mut c_void) -> *const std::ffi::c_char {
	std::ptr::null()
}

static API: EncodeAPI = EncodeAPI {
	open_encode_session_ex: open,
	initialize_encoder: initialize,
	reconfigure_encoder: reconfigure,
	destroy_encoder,
	get_encode_preset_config_ex: preset,
	create_input_buffer: create_input,
	destroy_input_buffer: destroy_input,
	lock_input_buffer: lock_input,
	unlock_input_buffer: unlock_input,
	create_bitstream_buffer: create_output,
	destroy_bitstream_buffer: destroy_output,
	lock_bitstream: lock_output,
	unlock_bitstream: unlock_output,
	map_input_resource: map,
	unmap_input_resource: unmap,
	register_resource: register,
	unregister_resource: unregister,
	encode_picture: encode,
	get_last_error_string: last_error,
};

/// An encoder on the scripted driver, which starts with no recorded calls.
pub(crate) fn encoder() -> Encoder {
	driver(|driver| *driver = Driver::default());
	Encoder {
		ptr: handle(),
		api: &API,
		_device: Arc::new(()),
	}
}

/// A 4x2 NV12 session on the scripted driver started with `config`.
pub(crate) fn session(config: NV_ENC_CONFIG) -> Session {
	let mut init = EncoderInitParams::new(GUID::default(), 4, 2);
	// SAFETY: the config holds no extension pointers.
	unsafe { init.encode_config(config) };
	let session = encoder()
		.start_session(NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12, init)
		.expect("the scripted driver starts every session");
	driver(|driver| driver.calls.clear());
	session
}

/// The encoder a session's buffers keep alive, to check it is released.
pub(crate) fn encoder_of(session: &Session) -> std::rc::Weak<Encoder> {
	Rc::downgrade(&session.inner.encoder)
}
