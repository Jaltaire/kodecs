// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! The context manages all locally available resources.
//!
//! It can be used to connect to another PipeWire instance (the main daemon, for example) and interact with it.
//!
//! This module contains wrappers for [`pw_context`](crate::sys::pw_context) and related items.

use std::ptr;

use crate::properties::{Properties, PropertiesBox};

mod box_;
pub(crate) use box_::*;
mod rc;
pub use rc::*;

/// Transparent wrapper around a [context](self).
///
/// This does not own the underlying object and is usually seen behind a `&` reference.
///
/// For the owning wrapper that can construct a context, see [`ContextRc`].
///
/// For an explanation of these, see [Smart pointers to PipeWire
/// objects](crate#smart-pointers-to-pipewire-objects).
#[repr(transparent)]
pub struct Context(crate::sys::pw_context);

impl Context {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_context {
		&self.0
	}

	/// Return a non-owning pointer valid only for this borrow.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_context {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	/// Copy the context's properties, which [`update_properties`](Self::update_properties) changes.
	pub fn properties(&self) -> PropertiesBox {
		unsafe {
			let props = crate::loaded().pw_context_get_properties(self.as_raw_ptr());
			// libpipewire returns the context's own properties, which live as long as it.
			#[expect(clippy::expect_used, reason = "libpipewire invariant, not daemon input")]
			let props = ptr::NonNull::new(props.cast_mut()).expect("context properties is NULL");
			props.cast::<Properties>().as_ref().to_owned()
		}
	}

	/// Merge properties into the local context. PipeWire’s return status is discarded.
	pub fn update_properties(&self, properties: &crate::spa::utils::dict::DictRef) {
		unsafe {
			crate::loaded().pw_context_update_properties(self.as_raw_ptr(), properties.as_raw_ptr());
		}
	}
}
