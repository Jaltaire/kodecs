// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::{fmt, mem::ManuallyDrop, ops::Deref, ptr};

use super::Properties;

/// Smart pointer providing unique ownership of a PipeWire [properties](super) object.
///
/// It edits its properties itself, never through a `&mut Properties`, so swapping two boxes'
/// contents swaps whole allocations:
///
/// ```compile_fail,E0596
/// # use kodecs_pipewire::properties::PropertiesBox;
/// fn swap(a: &mut PropertiesBox, b: &mut PropertiesBox) {
///     std::mem::swap(&mut **a, &mut **b);
/// }
/// ```
///
/// ```
/// # use kodecs_pipewire::properties::PropertiesBox;
/// fn swap(a: &mut PropertiesBox, b: &mut PropertiesBox) {
///     std::mem::swap(a, b);
/// }
/// ```
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
///
/// # Examples
/// Create a `PropertiesBox` struct and access the stored values by key:
/// ```no_run
/// use kodecs_pipewire::{properties::{properties, PropertiesBox}};
///
/// let props = properties!{
///     "Key" => "Value",
///     "OtherKey" => "OtherValue"
/// };
///
/// assert_eq!(Some("Value"), props.get("Key"));
/// assert_eq!(Some("OtherValue"), props.get("OtherKey"));
/// ```
pub struct PropertiesBox {
	ptr: ptr::NonNull<crate::sys::pw_properties>,
}

impl PropertiesBox {
	/// Create a new, initially empty `Properties` struct.
	///
	/// # Panics
	/// Panics unless [`crate::load`] succeeded.
	pub fn new() -> Self {
		// An empty dict avoids calling the variadic `pw_properties_new`.
		let empty = crate::spa::sys::spa_dict {
			flags: 0,
			n_items: 0,
			items: ptr::null(),
		};
		unsafe {
			let raw = std::ptr::NonNull::new(crate::loaded().pw_properties_new_dict(&empty))
				.expect("Newly created pw_properties should not be null");

			Self::from_raw(raw)
		}
	}

	/// Take ownership of an existing raw `pw_properties` pointer.
	///
	/// # Safety
	/// - The provided pointer must point to a valid, well-aligned `pw_properties` struct.
	/// - After this call, the returned `PropertiesBox` struct will assume ownership of the data pointed to,
	///   so that data must not be freed elsewhere.
	pub unsafe fn from_raw(ptr: ptr::NonNull<crate::sys::pw_properties>) -> Self {
		Self { ptr }
	}

	/// Give up ownership of the contained properties , returning a pointer to the raw `pw_properties` struct.
	///
	/// After this function, the caller is responsible for `pw_properties` struct,
	/// and should make sure it is freed when it is no longer needed.
	pub fn into_raw(self) -> *mut crate::sys::pw_properties {
		let this = ManuallyDrop::new(self);

		this.ptr.as_ptr()
	}

	// TODO: `fn from_string` that calls `crate::sys::pw_properties_new_string`
	// TODO: bindings for pw_properties_update_keys, pw_properties_update, pw_properties_add, pw_properties_add_keys

	/// Set `key` to `value`, failing with [`Error::InteriorNul`](crate::Error::InteriorNul)
	/// when either holds a NUL byte.
	pub fn insert<K, V>(&mut self, key: K, value: V) -> Result<(), crate::Error>
	where
		K: Into<Vec<u8>>,
		V: Into<Vec<u8>>,
	{
		let k = std::ffi::CString::new(key)?;
		let v = std::ffi::CString::new(value)?;
		unsafe { crate::loaded().pw_properties_set(self.as_raw_ptr(), k.as_ptr(), v.as_ptr()) };
		Ok(())
	}

	pub fn remove<T>(&mut self, key: T)
	where
		T: Into<Vec<u8>>,
	{
		// No key holds a NUL byte, so there is nothing to remove.
		let Ok(key) = std::ffi::CString::new(key) else {
			return;
		};
		unsafe { crate::loaded().pw_properties_set(self.as_raw_ptr(), key.as_ptr(), std::ptr::null()) };
	}

	pub fn clear(&mut self) {
		unsafe { crate::loaded().pw_properties_clear(self.as_raw_ptr()) }
	}

	/// Create a new `Properties` from a given dictionary.
	///
	/// All the keys and values from `dict` are copied.
	pub fn from_dict(dict: &crate::spa::utils::dict::DictRef) -> Self {
		let ptr = dict.as_raw();
		unsafe {
			let copy = crate::loaded().pw_properties_new_dict(ptr);
			Self::from_raw(ptr::NonNull::new(copy).expect("pw_properties_new_dict() returned NULL"))
		}
	}
}

impl AsRef<Properties> for PropertiesBox {
	fn as_ref(&self) -> &Properties {
		self.deref()
	}
}

impl AsRef<crate::spa::utils::dict::DictRef> for PropertiesBox {
	fn as_ref(&self) -> &crate::spa::utils::dict::DictRef {
		self.deref().as_ref()
	}
}

impl std::ops::Deref for PropertiesBox {
	type Target = Properties;

	fn deref(&self) -> &Self::Target {
		unsafe { self.ptr.cast().as_ref() }
	}
}

impl Default for PropertiesBox {
	fn default() -> Self {
		Self::new()
	}
}

impl Clone for PropertiesBox {
	fn clone(&self) -> Self {
		unsafe {
			let ptr = crate::loaded().pw_properties_copy(self.as_raw_ptr());
			// libpipewire returns NULL when the copy cannot allocate.
			let ptr = ptr::NonNull::new(ptr).expect("pw_properties_copy returned NULL");

			Self { ptr }
		}
	}
}

impl Drop for PropertiesBox {
	fn drop(&mut self) {
		unsafe { crate::loaded().pw_properties_free(self.ptr.as_ptr()) }
	}
}

impl fmt::Debug for PropertiesBox {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let dict: &crate::spa::utils::dict::DictRef = self.as_ref();
		// FIXME: Debug-print dict keys and values directly
		f.debug_tuple("PropertiesBox").field(dict).finish()
	}
}

/// A macro for creating a new `Properties` struct with predefined key-value pairs.
///
/// The macro accepts a list of `Key => Value` pairs, separated by commas.
///
/// # Panics
/// When a key or value holds a NUL byte; use [`PropertiesBox::insert`] for strings that may.
///
/// # Examples:
/// Create a `Properties` struct from literals.
/// ```no_run
/// use kodecs_pipewire::properties::properties;
///
/// let props = properties!{
///    "Key1" => "Value1",
///    "Key2" => "Value2",
/// };
/// ```
///
/// Any expression that evaluates to a `impl Into<Vec<u8>>` can be used for both keys and values.
/// ```no_run
/// use kodecs_pipewire::properties::properties;
///
/// let key = String::from("Key");
/// let value = vec![86, 97, 108, 117, 101]; // "Value" as an ASCII u8 vector.
/// let props = properties!{
///     key => value
/// };
///
/// assert_eq!(Some("Value"), props.get("Key"));
/// ```
#[macro_export]
macro_rules! __properties__ {
    {$($k:expr => $v:expr),+ $(,)?} => {{
        let mut properties = $crate::properties::PropertiesBox::new();
        $(
            properties.insert($k, $v).expect("properties! key or value holds a NUL byte");
        )*
        properties
    }};
}

pub use __properties__ as properties;
