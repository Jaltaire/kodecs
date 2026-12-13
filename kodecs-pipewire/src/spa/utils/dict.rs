// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Dictionary types and traits.

use bitflags::bitflags;
// re-exported as used in the static_dict! macro implementation
pub use crate::spa::sys::spa_dict_item;
use std::{ffi::CStr, fmt, marker::PhantomData};

/// Borrowed SPA dictionary of C string keys and values.
#[repr(transparent)]
pub struct DictRef(crate::spa::sys::spa_dict);

impl DictRef {
	/// Returns a reference to the raw [`crate::spa::sys::spa_dict`] this struct represents.
	pub fn as_raw(&self) -> &crate::spa::sys::spa_dict {
		&self.0
	}

	/// Returns the pointer to the raw [`crate::spa::sys::spa_dict`] this struct represents.
	///
	/// # Safety
	/// The returned pointer must not be used after the [`DictRef`] reference this method is called on becomes invalid.
	pub fn as_raw_ptr(&self) -> *mut crate::spa::sys::spa_dict {
		self.as_raw() as *const _ as *mut _
	}

	/// An iterator over all key-value pairs as `(&CStr, &CStr)` tuples.
	///
	/// Use [`iter`](Self::iter) to iterate over all valid utf-8 pairs as (&str, &str) tuples instead.
	pub fn iter_cstr(&self) -> CIter<'_> {
		CIter {
			items: self.items(),
			_phantom: PhantomData,
		}
	}

	fn items(&self) -> &[crate::spa::sys::spa_dict_item] {
		if self.0.items.is_null() {
			&[]
		} else {
			unsafe { std::slice::from_raw_parts(self.0.items, self.len()) }
		}
	}

	fn present(&self) -> Present<'_> {
		Present(self.items().iter())
	}

	/// An iterator over all key-value pairs that are valid utf-8, skipping NULL (None) values.
	/// The iterator element type is `(&str, &str)`.
	pub fn iter(&self) -> Iter<'_> {
		Iter { inner: self.present() }
	}

	/// An iterator over all keys that are valid utf-8, skipping entries with a NULL (None) value.
	/// The iterator element type is &str.
	pub fn keys(&self) -> Keys<'_> {
		Keys { inner: self.present() }
	}

	/// An iterator over all values that are valid utf-8, skipping NULL (None) values.
	/// The iterator element type is &str.
	pub fn values(&self) -> Values<'_> {
		Values { inner: self.present() }
	}

	/// Returns the number of key-value-pairs in the dict.
	/// This is the number of all pairs, not only pairs that are valid-utf8.
	pub fn len(&self) -> usize {
		self.0.n_items as usize
	}

	/// Returns `true` if the dict is empty, `false` if it is not.
	pub fn is_empty(&self) -> bool {
		self.len() == 0
	}

	/// Returns the bitflags that are set for the dict.
	pub fn flags(&self) -> Flags {
		Flags::from_bits_retain(self.0.flags)
	}

	/// Get the value associated with the provided key.
	///
	/// If the dict does not contain the key or the value is NULL or non-utf8, `None` is returned.
	/// Use [`iter_cstr`] if you need a non-utf8 key or value.
	///
	/// [`iter_cstr`]: #method.iter_cstr
	pub fn get(&self, key: &str) -> Option<&str> {
		self.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
	}
}
impl AsRef<Self> for DictRef {
	fn as_ref(&self) -> &Self {
		self
	}
}

impl std::fmt::Debug for DictRef {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		struct Entries<'a>(CIter<'a>);

		impl<'a> fmt::Debug for Entries<'a> {
			fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
				f.debug_map().entries(self.0.clone()).finish()
			}
		}

		f.debug_struct("DictRef")
			.field("flags", &self.flags())
			.field("entries", &Entries(self.iter_cstr()))
			.finish()
	}
}

bitflags! {
	/// Dictionary flags
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct Flags: u32 {
		// These flags are redefinitions from
		// https://gitlab.freedesktop.org/pipewire/pipewire/-/blob/master/spa/include/spa/utils/dict.h
		/// Dictionary has been sorted.
		const SORTED = crate::spa::sys::SPA_DICT_FLAG_SORTED;
	}
}

/// A dictionary string, with NULL (a native-protocol None) as empty.
unsafe fn c_str<'a>(ptr: *const std::os::raw::c_char) -> &'a CStr {
	if ptr.is_null() {
		c""
	} else {
		unsafe { CStr::from_ptr(ptr) }
	}
}

/// Entries whose key and value are both non-NULL, as `pw_properties` keeps when copying.
struct Present<'a>(std::slice::Iter<'a, crate::spa::sys::spa_dict_item>);

impl<'a> Iterator for Present<'a> {
	type Item = (&'a CStr, &'a CStr);

	fn next(&mut self) -> Option<Self::Item> {
		self.0.by_ref().find_map(|item| {
			(!item.key.is_null() && !item.value.is_null())
				.then(|| unsafe { (CStr::from_ptr(item.key), CStr::from_ptr(item.value)) })
		})
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		(0, Some(self.0.len()))
	}
}

/// Iterator on a dictionary's keys and values exposed as [`CStr`].
#[derive(Clone)]
pub struct CIter<'a> {
	items: &'a [crate::spa::sys::spa_dict_item],
	_phantom: PhantomData<&'a str>,
}

impl<'a> Iterator for CIter<'a> {
	type Item = (&'a CStr, &'a CStr);

	fn next(&mut self) -> Option<Self::Item> {
		self.items.split_first().map(|(item, rest)| {
			self.items = rest;
			(unsafe { c_str(item.key) }, unsafe { c_str(item.value) })
		})
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		let bound = self.items.len();
		// We know the exact value, so lower bound and upper bound are the same.
		(bound, Some(bound))
	}
}

/// Iterator on a dictionary's keys and values exposed as [`str`].
pub struct Iter<'a> {
	inner: Present<'a>,
}

impl<'a> Iterator for Iter<'a> {
	type Item = (&'a str, &'a str);

	fn next(&mut self) -> Option<Self::Item> {
		self.inner.find_map(|(k, v)| k.to_str().ok().zip(v.to_str().ok()))
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		// Lower bound is 0, as all keys left might not be valid UTF-8.
		(0, self.inner.size_hint().1)
	}
}

/// Iterator on a dictionary's keys.
pub struct Keys<'a> {
	inner: Present<'a>,
}

impl<'a> Iterator for Keys<'a> {
	type Item = &'a str;

	fn next(&mut self) -> Option<Self::Item> {
		self.inner.find_map(|(k, _)| k.to_str().ok())
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		(0, self.inner.size_hint().1)
	}
}

/// Iterator on a dictionary's values.
pub struct Values<'a> {
	inner: Present<'a>,
}

impl<'a> Iterator for Values<'a> {
	type Item = &'a str;

	fn next(&mut self) -> Option<Self::Item> {
		self.inner.find_map(|(_, v)| v.to_str().ok())
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		(0, self.inner.size_hint().1)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn null_value() {
		let items = [spa_dict_item {
			key: c"media.class".as_ptr(),
			value: std::ptr::null(),
		}];
		let raw = crate::spa::sys::spa_dict {
			flags: 0,
			n_items: 1,
			items: items.as_ptr(),
		};
		let dict = unsafe { &*(&raw as *const crate::spa::sys::spa_dict as *const DictRef) };
		assert_eq!(dict.iter_cstr().collect::<Vec<_>>(), [(c"media.class", c"")]);
		assert_eq!(dict.iter().count(), 0);
		assert_eq!(dict.get("media.class"), None);
	}
}
