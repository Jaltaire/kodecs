//! Fallible loading for the private NVENC function table.

use core::ffi::c_void;
use std::sync::OnceLock;

use super::result::StatusExt;
use crate::sys::nvEncodeAPI::{
	GUID, NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION, NVENCSTATUS, NV_ENCODE_API_FUNCTION_LIST,
	NV_ENCODE_API_FUNCTION_LIST_VER, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_INPUT_BUFFER,
	NV_ENC_INITIALIZE_PARAMS, NV_ENC_INPUT_PTR, NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_INPUT_BUFFER,
	NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, NV_ENC_OUTPUT_PTR, NV_ENC_PIC_PARAMS,
	NV_ENC_PRESET_CONFIG, NV_ENC_RECONFIGURE_PARAMS, NV_ENC_REGISTERED_PTR, NV_ENC_REGISTER_RESOURCE,
	NV_ENC_TUNING_INFO,
};
use crate::{loader, LoadError};

#[cfg(target_os = "linux")]
const CANDIDATES: &[&str] = &["libnvidia-encode.so.1", "libnvidia-encode.so"];
#[cfg(not(target_os = "linux"))]
const CANDIDATES: &[&str] = &[];

// `NVENCSTATUS` is an integer newtype, so every status the driver returns is valid.
type GetEncodePresetConfigEx =
	unsafe extern "C" fn(*mut c_void, GUID, GUID, NV_ENC_TUNING_INFO, *mut NV_ENC_PRESET_CONFIG) -> NVENCSTATUS;
type InitializeEncoder = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_INITIALIZE_PARAMS) -> NVENCSTATUS;
type CreateInputBuffer = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_INPUT_BUFFER) -> NVENCSTATUS;
type DestroyInputBuffer = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> NVENCSTATUS;
type CreateBitstreamBuffer = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_BITSTREAM_BUFFER) -> NVENCSTATUS;
type DestroyBitstreamBuffer = unsafe extern "C" fn(*mut c_void, NV_ENC_OUTPUT_PTR) -> NVENCSTATUS;
type EncodePicture = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_PIC_PARAMS) -> NVENCSTATUS;
type LockBitstream = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOCK_BITSTREAM) -> NVENCSTATUS;
type UnlockBitstream = unsafe extern "C" fn(*mut c_void, NV_ENC_OUTPUT_PTR) -> NVENCSTATUS;
type LockInputBuffer = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOCK_INPUT_BUFFER) -> NVENCSTATUS;
type UnlockInputBuffer = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> NVENCSTATUS;
type MapInputResource = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_MAP_INPUT_RESOURCE) -> NVENCSTATUS;
type UnmapInputResource = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> NVENCSTATUS;
type DestroyEncoder = unsafe extern "C" fn(encoder: *mut c_void) -> NVENCSTATUS;
type OpenEncodeSessionEx =
	unsafe extern "C" fn(*mut NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, *mut *mut c_void) -> NVENCSTATUS;
type RegisterResource = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_REGISTER_RESOURCE) -> NVENCSTATUS;
type UnregisterResource = unsafe extern "C" fn(*mut c_void, NV_ENC_REGISTERED_PTR) -> NVENCSTATUS;
type ReconfigureEncoder = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_RECONFIGURE_PARAMS) -> NVENCSTATUS;
type GetLastErrorString = unsafe extern "C" fn(encoder: *mut c_void) -> *const ::core::ffi::c_char;
type GetMaxVersion = unsafe extern "C" fn(*mut u32) -> NVENCSTATUS;
type CreateInstance = unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS;

#[derive(Clone, Copy)]
struct EntryPoints {
	get_max_version: GetMaxVersion,
	create_instance: CreateInstance,
}

fn entry_points() -> Result<EntryPoints, LoadError> {
	// Owns the library for the process, so the resolved function table stays valid.
	static LIBRARY: OnceLock<libloading::Library> = OnceLock::new();
	// SAFETY: these NVIDIA driver symbols match the SDK bootstrap signatures.
	unsafe {
		let library = loader::open(&LIBRARY, CANDIDATES)?;
		Ok(EntryPoints {
			get_max_version: loader::symbol(library, "NvEncodeAPIGetMaxSupportedVersion")?,
			create_instance: loader::symbol(library, "NvEncodeAPICreateInstance")?,
		})
	}
}

/// The private `NvEncodeAPI` function table.
#[derive(Debug, Clone)]
pub(crate) struct EncodeAPI {
	#[doc(alias = "NvEncOpenEncodeSessionEx")]
	pub open_encode_session_ex: OpenEncodeSessionEx,
	#[doc(alias = "NvEncInitializeEncoder")]
	pub initialize_encoder: InitializeEncoder,
	#[doc(alias = "NvEncReconfigureEncoder")]
	pub reconfigure_encoder: ReconfigureEncoder,
	#[doc(alias = "NvEncDestroyEncoder")]
	pub destroy_encoder: DestroyEncoder,
	#[doc(alias = "NvEncGetEncodePresetConfigEx")]
	pub get_encode_preset_config_ex: GetEncodePresetConfigEx,
	#[doc(alias = "NvEncCreateInputBuffer")]
	pub create_input_buffer: CreateInputBuffer,
	#[doc(alias = "NvEncDestroyInputBuffer")]
	pub destroy_input_buffer: DestroyInputBuffer,
	#[doc(alias = "NvLockInputBuffer")]
	pub lock_input_buffer: LockInputBuffer,
	#[doc(alias = "NvUnlockInputBuffer")]
	pub unlock_input_buffer: UnlockInputBuffer,
	#[doc(alias = "NvEncCreateBitstreamBuffer")]
	pub create_bitstream_buffer: CreateBitstreamBuffer,
	#[doc(alias = "NvEncDestroyBitstreamBuffer")]
	pub destroy_bitstream_buffer: DestroyBitstreamBuffer,
	#[doc(alias = "NvEncLockBitstream")]
	pub lock_bitstream: LockBitstream,
	#[doc(alias = "NvEncUnlockBitstream")]
	pub unlock_bitstream: UnlockBitstream,
	#[doc(alias = "NvEncMapInputResource")]
	pub map_input_resource: MapInputResource,
	#[doc(alias = "NvEncUnmapInputResource")]
	pub unmap_input_resource: UnmapInputResource,
	#[doc(alias = "NvEncRegisterResource")]
	pub register_resource: RegisterResource,
	#[doc(alias = "NvEncUnregisterResource")]
	pub unregister_resource: UnregisterResource,
	#[doc(alias = "NvEncEncodePicture")]
	pub encode_picture: EncodePicture,
	#[doc(alias = "NvEncGetLastErrorString")]
	pub get_last_error_string: GetLastErrorString,
}

pub(crate) fn get() -> Result<&'static EncodeAPI, LoadError> {
	static API: OnceLock<Result<EncodeAPI, LoadError>> = OnceLock::new();
	API.get_or_init(|| EncodeAPI::load_with(entry_points()))
		.as_ref()
		.map_err(Clone::clone)
}

impl EncodeAPI {
	fn load_with(entry_points: Result<EntryPoints, LoadError>) -> Result<Self, LoadError> {
		let entry_points = entry_points?;
		let mut version = 0;
		unsafe { (entry_points.get_max_version)(&mut version) }.result_without_string()?;
		let supported = (version >> 4, version & 0b1111);
		let required = (NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION);
		if supported < required {
			return Err(LoadError::UnsupportedVersion {
				required_major: required.0,
				required_minor: required.1,
				supported_major: supported.0,
				supported_minor: supported.1,
			});
		}

		let mut function_list = NV_ENCODE_API_FUNCTION_LIST {
			version: NV_ENCODE_API_FUNCTION_LIST_VER,
			..Default::default()
		};
		unsafe { (entry_points.create_instance)(&mut function_list) }.result_without_string()?;

		Self::from_function_list(function_list)
	}

	fn from_function_list(function_list: NV_ENCODE_API_FUNCTION_LIST) -> Result<Self, LoadError> {
		macro_rules! required {
			($field:ident) => {
				function_list.$field.ok_or_else(|| LoadError::Symbol {
					name: stringify!($field),
					reason: "driver returned an incomplete function table".to_owned(),
				})?
			};
		}

		Ok(Self {
			open_encode_session_ex: required!(nvEncOpenEncodeSessionEx),
			initialize_encoder: required!(nvEncInitializeEncoder),
			reconfigure_encoder: required!(nvEncReconfigureEncoder),
			destroy_encoder: required!(nvEncDestroyEncoder),

			get_encode_preset_config_ex: required!(nvEncGetEncodePresetConfigEx),
			create_input_buffer: required!(nvEncCreateInputBuffer),
			destroy_input_buffer: required!(nvEncDestroyInputBuffer),
			lock_input_buffer: required!(nvEncLockInputBuffer),
			unlock_input_buffer: required!(nvEncUnlockInputBuffer),
			create_bitstream_buffer: required!(nvEncCreateBitstreamBuffer),
			destroy_bitstream_buffer: required!(nvEncDestroyBitstreamBuffer),
			lock_bitstream: required!(nvEncLockBitstream),
			unlock_bitstream: required!(nvEncUnlockBitstream),
			map_input_resource: required!(nvEncMapInputResource),
			unmap_input_resource: required!(nvEncUnmapInputResource),
			register_resource: required!(nvEncRegisterResource),
			unregister_resource: required!(nvEncUnregisterResource),
			encode_picture: required!(nvEncEncodePicture),
			get_last_error_string: required!(nvEncGetLastErrorString),
		})
	}
}

#[cfg(test)]
mod test;
