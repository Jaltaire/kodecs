// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Properties are used to pass around arbitrary key/value pairs.
//!
//! This module contains wrappers for [`pw_properties`](crate::sys::pw_properties) and related items.

use std::{ffi::CString, fmt};

mod box_;
pub use box_::*;

/// Transparent wrapper around a [properties](self) object.
///
/// This does not own the underlying object and is only seen behind a `&` reference: a
/// `&mut Properties` could swap headers between two allocations whose items they then share.
///
/// For an owning wrapper that can construct properties, see [`PropertiesBox`].
///
/// For an explanation of these, see [Smart pointers to PipeWire
/// objects](crate#smart-pointers-to-pipewire-objects).
#[repr(transparent)]
pub struct Properties(crate::sys::pw_properties);

impl Properties {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_properties {
		&self.0
	}

	/// Obtain a pointer to the underlying `pw_properties` struct.
	///
	/// The pointer is only valid for the lifetime of the [`Properties`] struct the pointer was obtained from,
	/// and must not be dereferenced after it is dropped.
	///
	/// Ownership of the `pw_properties` struct is not transferred to the caller and must not be manually freed.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_properties {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	/// Borrow the key-value pairs as an SPA dictionary.
	pub fn dict(&self) -> &crate::spa::utils::dict::DictRef {
		unsafe { &*(&self.0.dict as *const crate::spa::sys::spa_dict as *const crate::spa::utils::dict::DictRef) }
	}

	// TODO: Impl as trait?
	/// Copy all entries into a separately owned dictionary.
	pub fn to_owned(&self) -> PropertiesBox {
		unsafe {
			let ptr = crate::loaded().pw_properties_copy(self.as_raw_ptr());
			// libpipewire returns NULL when the copy cannot allocate.
			PropertiesBox::from_raw(crate::allocated(ptr))
		}
	}

	/// Borrow a UTF-8 value, or return `None` for a missing key, a key containing NUL or invalid UTF-8 in the value.
	pub fn get(&self, key: &str) -> Option<&str> {
		// No key holds a NUL byte.
		let key = CString::new(key).ok()?;

		let res = unsafe { crate::loaded().pw_properties_get(self.as_raw_ptr().cast_const(), key.as_ptr()) };

		let res = if !res.is_null() {
			unsafe { Some(std::ffi::CStr::from_ptr(res)) }
		} else {
			None
		};

		// FIXME: Don't return `None` if result is non-utf8
		res.and_then(|res| res.to_str().ok())
	}
}

impl AsRef<crate::spa::utils::dict::DictRef> for Properties {
	fn as_ref(&self) -> &crate::spa::utils::dict::DictRef {
		self.dict()
	}
}

impl fmt::Debug for Properties {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// FIXME: Debug-print dict key and values directly
		f.debug_tuple("Properties").field(self.as_ref()).finish()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
	fn edit_and_copy() {
		crate::loader::load_test();
		let mut props = properties! { "K0" => "V0" };
		assert_eq!(props.dict().iter().collect::<Vec<_>>(), [("K0", "V0")]);

		let copy = props.clone();
		props.insert("K1", "V1").unwrap();
		assert!(matches!(props.insert("K\0", "V"), Err(crate::Error::InteriorNul)));
		assert!(matches!(props.insert("K", "V\0"), Err(crate::Error::InteriorNul)));
		props.remove("K0");
		props.remove("K1\0");
		assert_eq!(props.get("K1\0"), None);
		assert_eq!(props.dict().get("K0"), None);
		assert_eq!(props.dict().get("K1"), Some("V1"));
		assert_eq!(copy.dict().iter().collect::<Vec<_>>(), [("K0", "V0")]);

		let from_dict = PropertiesBox::from_dict(props.dict());
		let owned = std::ops::Deref::deref(&from_dict).to_owned();
		assert_eq!(owned.dict().iter().collect::<Vec<_>>(), [("K1", "V1")]);
	}
}
