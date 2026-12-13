//! Destroying streams, proxies, registries, cores, contexts, and loops only where libpipewire is not using them.
//!
//! libpipewire keeps using an object after emitting one of its events, and a stream is not
//! even refcounted, so an owner dropped inside a callback must not destroy its object there.
//! Every callback runs inside [`Dispatching`]; an owner dropped during one queues its destroy,
//! which runs once this thread is outside every callback: when a loop starts its next
//! iteration, `Loop::iterate` or `MainLoop::run` returns, or another owner drops.

use std::{
	cell::{Cell, RefCell},
	collections::VecDeque,
	ptr::NonNull,
};

use crate::spa::sys::{spa_hook, spa_loop_control_hooks, spa_loop_control_methods};

thread_local! {
	// Callbacks running on this thread, nested when a callback calls back into PipeWire.
	static DISPATCHING: Cell<usize> = const { Cell::new(0) };
	// Destroys queued by owners dropped in a callback, in drop order: an object's dependents
	// drop before it, so they destroy before it too.
	static DEFERRED: RefCell<VecDeque<Box<dyn FnOnce()>>> = RefCell::default();
}

/// Marks a callback running on this thread until dropped.
pub(crate) struct Dispatching(());

impl Dispatching {
	pub(crate) fn enter() -> Self {
		DISPATCHING.set(DISPATCHING.get().saturating_add(1));
		Self(())
	}
}

impl Drop for Dispatching {
	fn drop(&mut self) {
		DISPATCHING.set(DISPATCHING.get().saturating_sub(1));
	}
}

/// Run `destroy` now if no callback is running on this thread, after every destroy queued
/// before it; otherwise queue it.
pub(crate) fn destroy(destroy: impl FnOnce() + 'static) {
	if DISPATCHING.get() > 0 {
		DEFERRED.with_borrow_mut(|deferred| deferred.push_back(Box::new(destroy)));
	} else {
		drain();
		destroy();
	}
}

/// Run every queued destroy, unless a callback is running on this thread.
///
/// A destroy can emit events whose callbacks queue more, which run here too.
pub(crate) fn drain() {
	while DISPATCHING.get() == 0 {
		// A thread-local owner dropping during thread exit finds the queue gone; it has
		// nothing queued, since nothing on this thread runs callbacks any more.
		let Ok(Some(next)) = DEFERRED.try_with(|deferred| deferred.borrow_mut().pop_front()) else {
			return;
		};
		next();
	}
}

/// Drain the queue at the start of each iteration of `loop_`, until [`remove_hook`].
///
/// # Safety
/// `loop_` must be a live loop, and [`remove_hook`] must run before it is destroyed.
pub(crate) unsafe fn add_hook(loop_: *mut crate::sys::pw_loop) -> NonNull<spa_hook> {
	unsafe extern "C" fn before(_data: *mut libc::c_void) {
		// A nested iteration, from a callback running the loop, sees that callback and waits.
		drain();
	}
	unsafe extern "C" fn after(_data: *mut libc::c_void) {}
	// PipeWire 1.x refuses hooks without both callbacks.
	static HOOKS: spa_loop_control_hooks = spa_loop_control_hooks {
		// SPA_VERSION_LOOP_CONTROL_HOOKS, unchanged since 0.3.
		version: 0,
		before: Some(before),
		after: Some(after),
	};
	// SAFETY: a zeroed hook is an unlinked one, linked below at its stable heap address.
	let hook = NonNull::from(Box::leak(Box::new(unsafe { std::mem::zeroed::<spa_hook>() })));
	// SAFETY: the caller passes a live loop, whose control interface links the hook.
	unsafe {
		let control = (*loop_).control;
		crate::spa::spa_interface_call_method!(
			control,
			spa_loop_control_methods,
			add_hook,
			hook.as_ptr(),
			&HOOKS,
			std::ptr::null_mut()
		);
	}
	hook
}

/// Unlink and free a hook from [`add_hook`].
///
/// # Safety
/// `hook` must come from [`add_hook`] on a loop that is still live, and is freed here.
pub(crate) unsafe fn remove_hook(hook: NonNull<spa_hook>) {
	// SAFETY: the hook is linked into the live loop's list, which only this thread touches.
	unsafe {
		crate::spa::utils::hook::remove(hook.as_ptr());
		drop(Box::from_raw(hook.as_ptr()));
	}
}

#[cfg(test)]
mod test;
