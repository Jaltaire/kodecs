// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

/// A PipeWire call failure.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
	/// `libpipewire-0.3.so.0` or one of its symbols is unavailable.
	Load(crate::LoadError),
	/// PipeWire could not create the requested object or connection.
	CreationFailed,
	/// PipeWire could not allocate a proxy.
	NoMemory,
	/// The interface is unknown or does not match the requested proxy type.
	WrongProxyType,
	/// A PipeWire or system call failed with an errno.
	SpaError(crate::spa::utils::result::Error),
	/// [`Stream::connect`](crate::stream::Stream::connect) got a flag [`StreamFlags`](crate::stream::StreamFlags) does not define.
	UnsupportedFlags,
	/// A string argument contains a NUL byte, which C strings cannot hold.
	InteriorNul,
}

impl std::error::Error for Error {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		match self {
			Self::Load(error) => Some(error),
			Self::CreationFailed => None,
			Self::NoMemory => None,
			Self::WrongProxyType => None,
			Self::SpaError(error) => Some(error),
			Self::UnsupportedFlags => None,
			Self::InteriorNul => None,
		}
	}
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			// Each cause is the source, so name the context without repeating it.
			Self::Load(_) => f.write_str("failed to load PipeWire"),
			Self::CreationFailed => f.write_str("Creation failed"),
			Self::NoMemory => f.write_str("No memory"),
			Self::WrongProxyType => f.write_str("Wrong proxy type"),
			Self::SpaError(_) => f.write_str("PipeWire or system call failed"),
			Self::UnsupportedFlags => f.write_str("Unsupported stream flags"),
			Self::InteriorNul => f.write_str("String contains a NUL byte"),
		}
	}
}

impl From<crate::spa::utils::result::Error> for Error {
	fn from(value: crate::spa::utils::result::Error) -> Self {
		Self::SpaError(value)
	}
}

impl From<std::ffi::NulError> for Error {
	fn from(_: std::ffi::NulError) -> Self {
		Self::InteriorNul
	}
}

impl From<crate::LoadError> for Error {
	fn from(value: crate::LoadError) -> Self {
		Self::Load(value)
	}
}
