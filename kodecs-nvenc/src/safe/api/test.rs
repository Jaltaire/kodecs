use std::mem::{size_of, transmute_copy};

use super::*;

unsafe extern "C" fn unused_function() {}

unsafe extern "C" fn create_complete(functions: *mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS {
	unsafe { *functions = complete_function_list() };
	NVENCSTATUS::NV_ENC_SUCCESS
}

unsafe extern "C" fn create_unexpected(_functions: *mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS {
	panic!("create_instance must not be called after an unsupported version");
}

fn fake_function<T: Copy>() -> T {
	assert_eq!(size_of::<T>(), size_of::<unsafe extern "C" fn()>());
	// SAFETY: every function pointer has the same representation on the
	// supported targets. Tests only verify table construction and never call
	// these deliberately signature-erased pointers.
	unsafe { transmute_copy(&(unused_function as unsafe extern "C" fn())) }
}

fn complete_function_list() -> NV_ENCODE_API_FUNCTION_LIST {
	let mut functions = NV_ENCODE_API_FUNCTION_LIST {
		version: NV_ENCODE_API_FUNCTION_LIST_VER,
		..Default::default()
	};
	macro_rules! provide {
		($($field:ident),+ $(,)?) => {
			$(functions.$field = Some(fake_function());)+
		};
	}
	provide!(
		nvEncOpenEncodeSessionEx,
		nvEncInitializeEncoder,
		nvEncReconfigureEncoder,
		nvEncDestroyEncoder,
		nvEncGetEncodePresetConfigEx,
		nvEncCreateInputBuffer,
		nvEncDestroyInputBuffer,
		nvEncLockInputBuffer,
		nvEncUnlockInputBuffer,
		nvEncCreateBitstreamBuffer,
		nvEncDestroyBitstreamBuffer,
		nvEncLockBitstream,
		nvEncUnlockBitstream,
		nvEncMapInputResource,
		nvEncUnmapInputResource,
		nvEncRegisterResource,
		nvEncUnregisterResource,
		nvEncEncodePicture,
		nvEncGetLastErrorString,
	);
	functions
}

unsafe extern "C" fn current_version(version: *mut u32) -> NVENCSTATUS {
	unsafe { *version = (NVENCAPI_MAJOR_VERSION << 4) | NVENCAPI_MINOR_VERSION };
	NVENCSTATUS::NV_ENC_SUCCESS
}

unsafe extern "C" fn old_version(version: *mut u32) -> NVENCSTATUS {
	unsafe { *version = (NVENCAPI_MAJOR_VERSION - 1) << 4 };
	NVENCSTATUS::NV_ENC_SUCCESS
}

unsafe extern "C" fn create_incomplete(_functions: *mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS {
	NVENCSTATUS::NV_ENC_SUCCESS
}

#[test]
fn missing_library_is_an_error() {
	let error = EncodeAPI::load_with(Err(LoadError::Library {
		reason: "not installed".to_owned(),
	}))
	.unwrap_err();
	assert!(matches!(error, LoadError::Library { reason } if reason == "not installed"));
}

#[test]
fn missing_bootstrap_symbol_is_an_error() {
	let error = EncodeAPI::load_with(Err(LoadError::Symbol {
		name: "NvEncodeAPICreateInstance",
		reason: "not exported".to_owned(),
	}))
	.unwrap_err();
	assert!(matches!(
		error,
		LoadError::Symbol { name: "NvEncodeAPICreateInstance", reason } if reason == "not exported"
	));
}

#[test]
fn old_driver_is_rejected_before_table_creation() {
	let error = EncodeAPI::load_with(Ok(EntryPoints {
		get_max_version: old_version,
		create_instance: create_unexpected,
	}))
	.unwrap_err();
	assert!(matches!(error, LoadError::UnsupportedVersion { .. }));
}

#[test]
fn incomplete_driver_table_is_an_error() {
	let error = EncodeAPI::load_with(Ok(EntryPoints {
		get_max_version: current_version,
		create_instance: create_incomplete,
	}))
	.unwrap_err();
	assert!(matches!(
		error,
		LoadError::Symbol {
			name: "nvEncOpenEncodeSessionEx",
			..
		}
	));
}

#[test]
fn complete_driver_table_loads() {
	EncodeAPI::load_with(Ok(EntryPoints {
		get_max_version: current_version,
		create_instance: create_complete,
	}))
	.unwrap();
}

#[test]
fn unknown_driver_status_is_an_error() {
	// A status newer than these bindings, which a Rust enum could not hold.
	unsafe extern "C" fn destroy(_: *mut c_void) -> NVENCSTATUS {
		NVENCSTATUS(27)
	}

	let mut functions = complete_function_list();
	functions.nvEncDestroyEncoder = Some(destroy);
	let api = EncodeAPI::from_function_list(functions).unwrap();
	// SAFETY: this table entry is the stub above, which ignores its argument.
	let status = unsafe { (api.destroy_encoder)(std::ptr::null_mut()) };
	let error = status.result_without_string().unwrap_err();
	assert_eq!(error.kind(), crate::ErrorKind::Generic);
	assert_eq!(error.string(), Some("unknown NVENC status 27"));
}
