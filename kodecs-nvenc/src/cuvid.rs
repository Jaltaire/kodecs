//! Dynamically-loaded NVDEC (CUVID) entry points.
//!
//! The decoder API lives in `libnvcuvid` (part of the NVIDIA driver), a separate
//! library from the encoder's `libnvidia-encode`. The raw bindings in
//! [`sys`](crate::sys) declare the functions in an `extern "C"` block, but
//! calling those directly would make the *linker* require `libnvcuvid`, which a
//! GPU-less build machine doesn't have. So, like the encode side, everything is
//! resolved at runtime with dlopen, and [`Api::get`] returns an error when the
//! driver is absent so callers can fall back to another decoder.

use core::ffi::{c_int, c_uint, c_ulonglong};
use std::sync::OnceLock;

use cudarc::driver::sys::CUresult;

use crate::sys::cuviddec::{CUvideodecoder, CUVIDDECODECAPS, CUVIDDECODECREATEINFO, CUVIDPICPARAMS, CUVIDPROCPARAMS};
use crate::sys::nvcuvid::{CUvideoparser, CUVIDPARSERPARAMS, CUVIDSOURCEDATAPACKET};

/// A status code returned by an NVDEC entry point.
///
/// Use [`CUresult::try_from`] to convert it to a known CUDA status.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status(
	/// The numeric code returned by the driver.
	pub u32,
);

/// An NVDEC status code that has no corresponding [`CUresult`] variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unknown NVDEC status {0}")]
pub struct UnknownStatus(
	/// The numeric code returned by the driver.
	pub u32,
);

impl TryFrom<Status> for CUresult {
	type Error = UnknownStatus;

	fn try_from(status: Status) -> Result<Self, Self::Error> {
		macro_rules! known_statuses {
			($($name:ident),+ $(,)?) => {{
				$(const $name: u32 = CUresult::$name as u32;)+
				match status.0 {
					$($name => Ok(CUresult::$name),)+
					code => Err(UnknownStatus(code)),
				}
			}};
		}

		// Match the cudarc driver bindings for CUDA 12.2, selected in Cargo.toml.
		known_statuses!(
			CUDA_SUCCESS,
			CUDA_ERROR_INVALID_VALUE,
			CUDA_ERROR_OUT_OF_MEMORY,
			CUDA_ERROR_NOT_INITIALIZED,
			CUDA_ERROR_DEINITIALIZED,
			CUDA_ERROR_PROFILER_DISABLED,
			CUDA_ERROR_PROFILER_NOT_INITIALIZED,
			CUDA_ERROR_PROFILER_ALREADY_STARTED,
			CUDA_ERROR_PROFILER_ALREADY_STOPPED,
			CUDA_ERROR_STUB_LIBRARY,
			CUDA_ERROR_DEVICE_UNAVAILABLE,
			CUDA_ERROR_NO_DEVICE,
			CUDA_ERROR_INVALID_DEVICE,
			CUDA_ERROR_DEVICE_NOT_LICENSED,
			CUDA_ERROR_INVALID_IMAGE,
			CUDA_ERROR_INVALID_CONTEXT,
			CUDA_ERROR_CONTEXT_ALREADY_CURRENT,
			CUDA_ERROR_MAP_FAILED,
			CUDA_ERROR_UNMAP_FAILED,
			CUDA_ERROR_ARRAY_IS_MAPPED,
			CUDA_ERROR_ALREADY_MAPPED,
			CUDA_ERROR_NO_BINARY_FOR_GPU,
			CUDA_ERROR_ALREADY_ACQUIRED,
			CUDA_ERROR_NOT_MAPPED,
			CUDA_ERROR_NOT_MAPPED_AS_ARRAY,
			CUDA_ERROR_NOT_MAPPED_AS_POINTER,
			CUDA_ERROR_ECC_UNCORRECTABLE,
			CUDA_ERROR_UNSUPPORTED_LIMIT,
			CUDA_ERROR_CONTEXT_ALREADY_IN_USE,
			CUDA_ERROR_PEER_ACCESS_UNSUPPORTED,
			CUDA_ERROR_INVALID_PTX,
			CUDA_ERROR_INVALID_GRAPHICS_CONTEXT,
			CUDA_ERROR_NVLINK_UNCORRECTABLE,
			CUDA_ERROR_JIT_COMPILER_NOT_FOUND,
			CUDA_ERROR_UNSUPPORTED_PTX_VERSION,
			CUDA_ERROR_JIT_COMPILATION_DISABLED,
			CUDA_ERROR_UNSUPPORTED_EXEC_AFFINITY,
			CUDA_ERROR_UNSUPPORTED_DEVSIDE_SYNC,
			CUDA_ERROR_INVALID_SOURCE,
			CUDA_ERROR_FILE_NOT_FOUND,
			CUDA_ERROR_SHARED_OBJECT_SYMBOL_NOT_FOUND,
			CUDA_ERROR_SHARED_OBJECT_INIT_FAILED,
			CUDA_ERROR_OPERATING_SYSTEM,
			CUDA_ERROR_INVALID_HANDLE,
			CUDA_ERROR_ILLEGAL_STATE,
			CUDA_ERROR_NOT_FOUND,
			CUDA_ERROR_NOT_READY,
			CUDA_ERROR_ILLEGAL_ADDRESS,
			CUDA_ERROR_LAUNCH_OUT_OF_RESOURCES,
			CUDA_ERROR_LAUNCH_TIMEOUT,
			CUDA_ERROR_LAUNCH_INCOMPATIBLE_TEXTURING,
			CUDA_ERROR_PEER_ACCESS_ALREADY_ENABLED,
			CUDA_ERROR_PEER_ACCESS_NOT_ENABLED,
			CUDA_ERROR_PRIMARY_CONTEXT_ACTIVE,
			CUDA_ERROR_CONTEXT_IS_DESTROYED,
			CUDA_ERROR_ASSERT,
			CUDA_ERROR_TOO_MANY_PEERS,
			CUDA_ERROR_HOST_MEMORY_ALREADY_REGISTERED,
			CUDA_ERROR_HOST_MEMORY_NOT_REGISTERED,
			CUDA_ERROR_HARDWARE_STACK_ERROR,
			CUDA_ERROR_ILLEGAL_INSTRUCTION,
			CUDA_ERROR_MISALIGNED_ADDRESS,
			CUDA_ERROR_INVALID_ADDRESS_SPACE,
			CUDA_ERROR_INVALID_PC,
			CUDA_ERROR_LAUNCH_FAILED,
			CUDA_ERROR_COOPERATIVE_LAUNCH_TOO_LARGE,
			CUDA_ERROR_NOT_PERMITTED,
			CUDA_ERROR_NOT_SUPPORTED,
			CUDA_ERROR_SYSTEM_NOT_READY,
			CUDA_ERROR_SYSTEM_DRIVER_MISMATCH,
			CUDA_ERROR_COMPAT_NOT_SUPPORTED_ON_DEVICE,
			CUDA_ERROR_MPS_CONNECTION_FAILED,
			CUDA_ERROR_MPS_RPC_FAILURE,
			CUDA_ERROR_MPS_SERVER_NOT_READY,
			CUDA_ERROR_MPS_MAX_CLIENTS_REACHED,
			CUDA_ERROR_MPS_MAX_CONNECTIONS_REACHED,
			CUDA_ERROR_MPS_CLIENT_TERMINATED,
			CUDA_ERROR_CDP_NOT_SUPPORTED,
			CUDA_ERROR_CDP_VERSION_MISMATCH,
			CUDA_ERROR_STREAM_CAPTURE_UNSUPPORTED,
			CUDA_ERROR_STREAM_CAPTURE_INVALIDATED,
			CUDA_ERROR_STREAM_CAPTURE_MERGE,
			CUDA_ERROR_STREAM_CAPTURE_UNMATCHED,
			CUDA_ERROR_STREAM_CAPTURE_UNJOINED,
			CUDA_ERROR_STREAM_CAPTURE_ISOLATION,
			CUDA_ERROR_STREAM_CAPTURE_IMPLICIT,
			CUDA_ERROR_CAPTURED_EVENT,
			CUDA_ERROR_STREAM_CAPTURE_WRONG_THREAD,
			CUDA_ERROR_TIMEOUT,
			CUDA_ERROR_GRAPH_EXEC_UPDATE_FAILURE,
			CUDA_ERROR_EXTERNAL_DEVICE,
			CUDA_ERROR_INVALID_CLUSTER_SIZE,
			CUDA_ERROR_UNKNOWN,
		)
	}
}

// Function type aliases matching the declarations in `sys`.
type CreateVideoParser = unsafe extern "C" fn(*mut CUvideoparser, *mut CUVIDPARSERPARAMS) -> Status;
type ParseVideoData = unsafe extern "C" fn(CUvideoparser, *mut CUVIDSOURCEDATAPACKET) -> Status;
type DestroyVideoParser = unsafe extern "C" fn(CUvideoparser) -> Status;
type GetDecoderCaps = unsafe extern "C" fn(*mut CUVIDDECODECAPS) -> Status;
type CreateDecoder = unsafe extern "C" fn(*mut CUvideodecoder, *mut CUVIDDECODECREATEINFO) -> Status;
type DestroyDecoder = unsafe extern "C" fn(CUvideodecoder) -> Status;
type DecodePicture = unsafe extern "C" fn(CUvideodecoder, *mut CUVIDPICPARAMS) -> Status;
type MapVideoFrame64 =
	unsafe extern "C" fn(CUvideodecoder, c_int, *mut c_ulonglong, *mut c_uint, *mut CUVIDPROCPARAMS) -> Status;
type UnmapVideoFrame64 = unsafe extern "C" fn(CUvideodecoder, c_ulonglong) -> Status;

/// The NVDEC entry points, resolved from `libnvcuvid` at runtime.
///
/// A caller drives the usual CUVID flow: create a parser
/// ([`create_video_parser`](Self::create_video_parser)), feed it bitstream
/// packets, and inside the parser callbacks create a decoder, decode pictures,
/// and map/unmap the decoded frames. All calls require a current CUDA context.
pub struct Api {
	/// Creates a bitstream parser.
	#[doc(alias = "cuvidCreateVideoParser")]
	pub create_video_parser: CreateVideoParser,
	/// Feeds a bitstream packet to a parser.
	#[doc(alias = "cuvidParseVideoData")]
	pub parse_video_data: ParseVideoData,
	/// Destroys a parser.
	#[doc(alias = "cuvidDestroyVideoParser")]
	pub destroy_video_parser: DestroyVideoParser,
	/// Queries what the decoder supports for a codec and format.
	#[doc(alias = "cuvidGetDecoderCaps")]
	pub get_decoder_caps: GetDecoderCaps,
	/// Creates a decoder.
	#[doc(alias = "cuvidCreateDecoder")]
	pub create_decoder: CreateDecoder,
	/// Destroys a decoder.
	#[doc(alias = "cuvidDestroyDecoder")]
	pub destroy_decoder: DestroyDecoder,
	/// Submits one picture to a decoder.
	#[doc(alias = "cuvidDecodePicture")]
	pub decode_picture: DecodePicture,
	/// Maps a decoded frame for reading.
	#[doc(alias = "cuvidMapVideoFrame64")]
	pub map_video_frame: MapVideoFrame64,
	/// Unmaps a frame mapped by `map_video_frame`.
	#[doc(alias = "cuvidUnmapVideoFrame64")]
	pub unmap_video_frame: UnmapVideoFrame64,
}

impl Api {
	/// The dlopen'd NVDEC API, or an error when `libnvcuvid` (or one of its
	/// symbols) is unavailable, i.e. the NVIDIA driver is not installed.
	pub fn get() -> Result<&'static Api, crate::LoadError> {
		static API: OnceLock<Result<Api, crate::LoadError>> = OnceLock::new();
		API.get_or_init(Api::load).as_ref().map_err(Clone::clone)
	}

	fn load() -> Result<Api, crate::LoadError> {
		// `.so.1` is the versioned SONAME present at runtime; `.so` is the dev
		// symlink.
		#[cfg(target_os = "linux")]
		const CANDIDATES: &[&str] = &["libnvcuvid.so.1", "libnvcuvid.so"];
		// The bindings are Linux's, so other platforms never load the driver;
		// loading always fails there with a clear error.
		#[cfg(not(target_os = "linux"))]
		const CANDIDATES: &[&str] = &[];

		// Owns the library for the process, so the resolved function pointers stay valid.
		static LIBRARY: OnceLock<libloading::Library> = OnceLock::new();
		// SAFETY: loading the NVIDIA driver library runs its initializers, which
		// is sound for driver libs.
		unsafe {
			let library = crate::loader::open(&LIBRARY, CANDIDATES)?;
			// Each symbol matches the SDK declaration, with an integer-compatible Status return.
			Ok(Api {
				create_video_parser: crate::loader::symbol(library, "cuvidCreateVideoParser")?,
				parse_video_data: crate::loader::symbol(library, "cuvidParseVideoData")?,
				destroy_video_parser: crate::loader::symbol(library, "cuvidDestroyVideoParser")?,
				get_decoder_caps: crate::loader::symbol(library, "cuvidGetDecoderCaps")?,
				create_decoder: crate::loader::symbol(library, "cuvidCreateDecoder")?,
				destroy_decoder: crate::loader::symbol(library, "cuvidDestroyDecoder")?,
				decode_picture: crate::loader::symbol(library, "cuvidDecodePicture")?,
				map_video_frame: crate::loader::symbol(library, "cuvidMapVideoFrame64")?,
				unmap_video_frame: crate::loader::symbol(library, "cuvidUnmapVideoFrame64")?,
			})
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	#[ignore = "requires the NVIDIA decode driver"]
	fn driver_exports_decoder_api() {
		Api::get().expect("NVDEC driver entry points");
	}

	#[test]
	fn unknown_driver_status_is_an_error() {
		unsafe extern "C" fn destroy_parser(_: CUvideoparser) -> u32 {
			9
		}

		// SAFETY: Status is ABI-compatible with u32.
		let destroy: DestroyVideoParser = unsafe {
			std::mem::transmute::<unsafe extern "C" fn(CUvideoparser) -> u32, DestroyVideoParser>(destroy_parser)
		};
		// SAFETY: the stub ignores the parser pointer.
		let status = unsafe { destroy(std::ptr::null_mut()) };
		assert_eq!(CUresult::try_from(status), Err(UnknownStatus(9)));
	}

	#[test]
	fn known_driver_statuses_convert_to_cuda_results() {
		for result in [
			CUresult::CUDA_SUCCESS,
			CUresult::CUDA_ERROR_NOT_SUPPORTED,
			CUresult::CUDA_ERROR_UNKNOWN,
		] {
			assert_eq!(CUresult::try_from(Status(result as u32)), Ok(result));
		}
	}
}
