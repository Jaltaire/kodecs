// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::{
	ffi::{CStr, CString},
	ops::Deref,
	ptr,
	rc::{Rc, Weak},
};

use crate::{
	Error,
	core::CoreRc,
	properties::PropertiesBox,
	stream::{Stream, StreamBox},
};

#[derive(Debug)]
struct StreamRcInner {
	stream: StreamBox<'static>,
	// Store the core here, so that the core is not dropped before the stream,
	// which may lead to undefined behaviour. Rusts drop order of struct fields
	// (from top to bottom) ensures that this is always destroyed _after_ the context.
	_core: CoreRc,
}

/// Reference counting smart pointer providing shared ownership of a PipeWire [stream](super).
///
/// For the non-owning variant, see [`StreamWeak`].
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
#[derive(Clone, Debug)]
pub struct StreamRc {
	inner: Rc<StreamRcInner>,
}

impl StreamRc {
	/// Create an unconnected stream that owns its properties and retains the core.
	/// Returns `InteriorNul` for a NUL in the name or `CreationFailed` if PipeWire cannot create it.
	pub fn new(core: CoreRc, name: &str, properties: PropertiesBox) -> Result<StreamRc, Error> {
		StreamRc::new_cstr(core, &CString::new(name)?, properties)
	}

	/// Create an unconnected stream with a C name, returning `CreationFailed` if creation fails.
	pub fn new_cstr(core: CoreRc, name: &CStr, properties: PropertiesBox) -> Result<StreamRc, Error> {
		unsafe {
			let stream = crate::loaded().pw_stream_new(core.as_raw_ptr(), name.as_ptr(), properties.into_raw());
			let stream = ptr::NonNull::new(stream).ok_or(Error::CreationFailed)?;

			let stream: StreamBox<'static> = StreamBox::from_raw(stream);

			Ok(Self {
				inner: Rc::new(StreamRcInner { stream, _core: core }),
			})
		}
	}

	/// Make a weak reference that does not keep the object alive.
	pub fn downgrade(&self) -> StreamWeak {
		let weak = Rc::downgrade(&self.inner);
		StreamWeak { weak }
	}
}

impl std::ops::Deref for StreamRc {
	type Target = Stream;

	fn deref(&self) -> &Self::Target {
		self.inner.stream.deref()
	}
}

impl std::convert::AsRef<Stream> for StreamRc {
	fn as_ref(&self) -> &Stream {
		self.deref()
	}
}

/// Non-owning reference to a [stream](super) managed by [`StreamRc`].
///
/// The stream can be accessed by calling [`upgrade`](Self::upgrade).
pub struct StreamWeak {
	weak: Weak<StreamRcInner>,
}

impl StreamWeak {
	/// Acquire a strong reference, or return `None` if the last owner has dropped.
	pub fn upgrade(&self) -> Option<StreamRc> {
		self.weak.upgrade().map(|inner| StreamRc { inner })
	}
}
