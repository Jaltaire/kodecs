// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Wrapper that runs a [loop](crate::loop_) in the current thread.
//!
//! This module contains wrappers for [`pw_main_loop`](crate::sys::pw_main_loop) and related items.

use crate::loop_::Loop;

mod box_;
pub(crate) use box_::*;
mod rc;
pub use rc::*;

/// Transparent wrapper around a [main loop](self).
///
/// This does not own the underlying object and is usually seen behind a `&` reference.
///
/// For the owning wrapper that can construct main loops, see [`MainLoopRc`].
///
/// For an explanation of these, see [Smart pointers to PipeWire
/// objects](crate#smart-pointers-to-pipewire-objects).
#[repr(transparent)]
pub struct MainLoop(crate::sys::pw_main_loop);

impl MainLoop {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_main_loop {
		&self.0
	}

	/// Return a non-owning pointer valid only for this borrow.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_main_loop {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	/// Borrow the event loop to register sources or drive a single iteration.
	pub fn loop_(&self) -> &Loop {
		// SAFETY: every `MainLoop` borrows from a box whose construction checked the loop is
		// non-null, and a main loop's loop lives as long as it does.
		unsafe { &*crate::loaded().pw_main_loop_get_loop(self.as_raw_ptr()).cast::<Loop>() }
	}

	/// Run the loop until [`quit`](Self::quit).
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`](crate::buffer::Buffer), which events could unmap.
	pub fn run(&self) {
		crate::buffer::assert_none_dequeued("run a loop");
		unsafe {
			crate::loaded().pw_main_loop_run(self.as_raw_ptr());
		}
		// Destroy what the last iteration's callbacks dropped, rather than wait for another run.
		crate::teardown::drain();
	}

	/// Request that [`run`](Self::run) return after control passes back to the loop.
	pub fn quit(&self) {
		unsafe {
			crate::loaded().pw_main_loop_quit(self.as_raw_ptr());
		}
	}
}

impl std::convert::AsRef<Loop> for MainLoop {
	fn as_ref(&self) -> &Loop {
		self.loop_()
	}
}
