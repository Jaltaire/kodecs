//! Defines a wrapper around
//! [`NVENCSTATUS`](crate::sys::nvEncodeAPI::NVENCSTATUS) to provide ergonomic
//! error handling.

use std::{
	error::Error,
	ffi::{c_char, CStr},
	fmt,
};

use super::encoder::Encoder;
use crate::sys::nvEncodeAPI::NVENCSTATUS;

/// Wrapper enum around [`NVENCSTATUS`].
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum ErrorKind {
	/// No encode capable devices were detected.
	NoEncodeDevice = 1,
	/// The device passed by the client is not supported.
	UnsupportedDevice = 2,
	/// The encoder device supplied by the client is not valid.
	InvalidEncoderDevice = 3,
	/// The device passed to the API call is invalid.
	InvalidDevice = 4,
	/// The device passed to the API call is no longer available
	/// and needs to be reinitialized. The clients need to destroy the
	/// current encoder session by freeing the allocated input output
	/// buffers and destroying the device and create a new encoding session.
	DeviceNotExist = 5,
	/// One or more of the pointers passed to the API call is invalid.
	InvalidPtr = 6,
	/// The completion event passed in the `NvEncEncodePicture`
	/// call is invalid.
	InvalidEvent = 7,
	/// One or more of the parameter passed to the API call is invalid.
	InvalidParam = 8,
	/// An API call was made in wrong sequence or order.
	InvalidCall = 9,
	/// the API call failed because it was unable to allocate enough memory
	/// to perform the requested operation.
	OutOfMemory = 10,
	/// The encoder has not been initialized with
	/// `NvEncInitializeEncoder` or that initialization has failed.
	/// The client cannot allocate input or output buffers or do any encoding
	/// related operation before successfully initializing the encoder.
	EncoderNotInitialized = 11,
	/// An unsupported parameter was passed by the client.
	UnsupportedParam = 12,
	/// The `NvEncLockBitstream` failed to lock the output
	/// buffer. This happens when the client makes a non-blocking lock call
	/// to access the output bitstream by passing the `doNotWait` flag.
	/// This is not a fatal error and client should retry the same operation
	/// after few milliseconds.
	LockBusy = 13,
	/// The size of the user buffer passed by the client is insufficient for
	/// the requested operation.
	NotEnoughBuffer = 14,
	/// An invalid struct version was used by the client.
	InvalidVersion = 15,
	/// `NvEncMapInputResource` failed to map the client provided
	/// input resource.
	MapFailed = 16,
	/// The encode driver requires more input buffers to produce an output
	/// bitstream. If this error is returned from `NvEncEncodePicture`,
	/// this is not a fatal error. If the client is encoding with B frames
	/// then, `NvEncEncodePicture` might be buffering the input
	/// frame for re-ordering.
	///
	/// A client operating in synchronous mode cannot call
	/// `NvEncLockBitstream` on the output bitstream buffer if
	/// `NvEncEncodePicture` returned this variant. The client must
	/// continue providing input frames until encode driver returns
	/// successfully. After a success the client
	/// can call `NvEncLockBitstream` on the output buffers in the
	/// same order in which it has called `NvEncEncodePicture`.
	NeedMoreInput = 17,
	/// The hardware encoder is busy encoding and is unable to encode
	/// the input. The client should call `NvEncEncodePicture` again
	/// after few milliseconds.
	EncoderBusy = 18,
	/// The completion event passed in `NvEncEncodePicture`
	/// has not been registered with encoder driver using
	/// `NvEncRegisterAsyncEvent`.
	EventNotRegistered = 19,
	/// An unknown internal error has occurred.
	Generic = 20,
	/// The client is attempting to use a feature
	/// that is not available for the license type for the current system.
	IncompatibleClientKey = 21,
	/// the client is attempting to use a feature
	/// that is not implemented for the current version.
	Unimplemented = 22,
	/// `NvEncRegisterResource` failed to register the resource.
	ResourceRegisterFailed = 23,
	/// The client is attempting to unregister a resource
	/// that has not been successfully registered.
	ResourceNotRegistered = 24,
	/// The client is attempting to unmap a resource
	/// that has not been successfully mapped.
	ResourceNotMapped = 25,
	/// The encode driver requires more output buffers to write an
	/// output bitstream. If this error is returned from
	/// `NvEncRestoreEncoderState`, this is not a fatal error. If the
	/// client is encoding with B frames then,
	/// `NvEncRestoreEncoderState` API might be requiring the extra
	/// output buffer for accommodating overlay frame output in a separate
	/// buffer, for AV1 codec. In this case, the client must call
	/// `NvEncRestoreEncoderState` API again with
	/// an output bitstream as input along with the parameters in the previous
	/// call. When operating in asynchronous mode of encoding, client must
	/// also specify the completion event.
	NeedMoreOutput = 26,
}

/// Wrapper struct around [`NVENCSTATUS`].
///
/// This struct also contains a string with additional info
/// when it is relevant and available.
#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub struct EncodeError {
	kind: ErrorKind,
	string: Option<String>,
	cleanup: Option<Box<Self>>,
}

impl EncodeError {
	/// Build an error for a condition this wrapper detects itself, rather than
	/// one reported by an NVENC call.
	pub(crate) fn new(kind: ErrorKind, string: Option<String>) -> Self {
		Self {
			kind,
			string,
			cleanup: None,
		}
	}

	/// Attach a cleanup failure without replacing the primary error.
	pub(crate) fn with_cleanup(mut self, cleanup: Self) -> Self {
		self.cleanup = Some(Box::new(cleanup));
		self
	}

	/// Getter for the error kind.
	#[must_use]
	pub fn kind(&self) -> ErrorKind {
		self.kind
	}

	/// Getter for the error string.
	#[must_use]
	pub fn string(&self) -> Option<&str> {
		self.string.as_deref()
	}

	/// An error encountered while rolling back the failed operation.
	#[must_use]
	pub fn cleanup(&self) -> Option<&Self> {
		self.cleanup.as_deref()
	}
}

impl fmt::Display for EncodeError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match &self.string {
			Some(s) => write!(f, "{:?}: {s}", self.kind),
			None => write!(f, "{:?}", self.kind),
		}?;
		if let Some(cleanup) = &self.cleanup {
			write!(f, "; cleanup failed: {cleanup}")?;
		}
		Ok(())
	}
}

impl Error for EncodeError {
	fn source(&self) -> Option<&(dyn Error + 'static)> {
		self.cleanup.as_deref().map(|error| error as &dyn Error)
	}
}

macro_rules! statuses {
	($($code:ident => $kind:ident),+ $(,)?) => {
		impl StatusExt for NVENCSTATUS {
			fn result_without_string(self) -> Result<(), EncodeError> {
				match self {
					Self::NV_ENC_SUCCESS => Ok(()),
					$(Self::$code => Err(EncodeError::new(ErrorKind::$kind, None)),)+
					Self(raw) => Err(EncodeError::new(ErrorKind::Generic, Some(format!("unknown NVENC status {raw}")))),
				}
			}
		}
	};
}

statuses!(
	NV_ENC_ERR_NO_ENCODE_DEVICE => NoEncodeDevice,
	NV_ENC_ERR_UNSUPPORTED_DEVICE => UnsupportedDevice,
	NV_ENC_ERR_INVALID_ENCODERDEVICE => InvalidEncoderDevice,
	NV_ENC_ERR_INVALID_DEVICE => InvalidDevice,
	NV_ENC_ERR_DEVICE_NOT_EXIST => DeviceNotExist,
	NV_ENC_ERR_INVALID_PTR => InvalidPtr,
	NV_ENC_ERR_INVALID_EVENT => InvalidEvent,
	NV_ENC_ERR_INVALID_PARAM => InvalidParam,
	NV_ENC_ERR_INVALID_CALL => InvalidCall,
	NV_ENC_ERR_OUT_OF_MEMORY => OutOfMemory,
	NV_ENC_ERR_ENCODER_NOT_INITIALIZED => EncoderNotInitialized,
	NV_ENC_ERR_UNSUPPORTED_PARAM => UnsupportedParam,
	NV_ENC_ERR_LOCK_BUSY => LockBusy,
	NV_ENC_ERR_NOT_ENOUGH_BUFFER => NotEnoughBuffer,
	NV_ENC_ERR_INVALID_VERSION => InvalidVersion,
	NV_ENC_ERR_MAP_FAILED => MapFailed,
	NV_ENC_ERR_NEED_MORE_INPUT => NeedMoreInput,
	NV_ENC_ERR_ENCODER_BUSY => EncoderBusy,
	NV_ENC_ERR_EVENT_NOT_REGISTERD => EventNotRegistered,
	NV_ENC_ERR_GENERIC => Generic,
	NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY => IncompatibleClientKey,
	NV_ENC_ERR_UNIMPLEMENTED => Unimplemented,
	NV_ENC_ERR_RESOURCE_REGISTER_FAILED => ResourceRegisterFailed,
	NV_ENC_ERR_RESOURCE_NOT_REGISTERED => ResourceNotRegistered,
	NV_ENC_ERR_RESOURCE_NOT_MAPPED => ResourceNotMapped,
	NV_ENC_ERR_NEED_MORE_OUTPUT => NeedMoreOutput,
);

pub(super) trait StatusExt: Sized {
	fn result_without_string(self) -> Result<(), EncodeError>;

	fn result(self, encoder: &Encoder) -> Result<(), EncodeError> {
		self.result_without_string().map_err(|mut err| {
			err.string = match err.kind {
				// Avoid getting the string if it is not needed, or already set for an unknown status.
				ErrorKind::LockBusy | ErrorKind::EncoderBusy | ErrorKind::NeedMoreInput | ErrorKind::OutOfMemory => {
					None
				}
				_ if err.string.is_some() => err.string.take(),
				// Otherwise allocate an owned `String` with the error.
				_ => unsafe { last_error_string((encoder.api.get_last_error_string)(encoder.ptr)) },
			}
			.filter(|s| !s.is_empty());
			err
		})
	}
}

/// Copy the driver's last error message; the driver has none for an encoder it
/// cannot describe, and answers with a null pointer.
///
/// # Safety
///
/// A non-null `ptr` must point at a NUL-terminated string that outlives the call.
unsafe fn last_error_string(ptr: *const c_char) -> Option<String> {
	if ptr.is_null() {
		return None;
	}
	Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
	use std::ffi::CString;

	use super::*;

	#[test]
	fn missing_error_string_is_none() {
		assert_eq!(unsafe { last_error_string(std::ptr::null()) }, None);
	}

	#[test]
	fn error_string_is_copied() {
		let message = CString::new("EncodeAPI Internal Error.").unwrap();
		assert_eq!(
			unsafe { last_error_string(message.as_ptr()) }.as_deref(),
			Some("EncodeAPI Internal Error.")
		);
	}
}
