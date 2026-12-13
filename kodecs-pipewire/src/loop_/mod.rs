// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! The PipeWire event loop responsible for listening to and handling events.
//!
//! For a wrapper that continuously runs a loop in the current thread, see [`main_loop`](crate::main_loop).
//!
//! This module contains wrappers for [`pw_loop`](crate::sys::pw_loop) and related items.

use std::{convert::TryInto, os::unix::prelude::*, ptr, rc::Rc, time::Duration};

use crate::listener::dispatch;
use crate::spa::{spa_interface_call_method, support::system::IoFlags, utils::result::SpaResult};
use libc::{c_int, c_void};

mod box_;
pub(crate) use box_::*;
mod rc;
pub use rc::*;
#[cfg(test)]
mod test;

/// Unwrap a source libpipewire created, aborting with its errno when it returned NULL.
///
/// NULL means libpipewire ran out of memory or fds, or could not poll the fd. Its failure path
/// (`spa/plugins/support/loop.c` `error_exit_free`, through 1.6.11 and upstream master) frees the
/// source while it is still linked into the loop's source list, so the loop is corrupt: returning
/// an error, or a panic that unwinds, would let safe code reach a use-after-free on that loop.
fn source_or_abort(source: *mut crate::spa::sys::spa_source) -> ptr::NonNull<crate::spa::sys::spa_source> {
	let Some(ptr) = ptr::NonNull::new(source) else {
		let err = std::io::Error::last_os_error();
		// Nothing here may unwind past `abort`: `eprintln!` panics when stderr fails, and formatting
		// an OS error panics when `strerror_r` does, so write fallibly and catch any panic.
		let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
			use std::io::Write as _;
			let _ = writeln!(
				std::io::stderr(),
				"kodecs-pipewire: PipeWire could not create a loop source: {err}"
			);
		}));
		std::process::abort();
	};
	ptr
}

/// Transparent wrapper around a [loop](self).
///
/// This does not own the underlying object and is usually seen behind a `&` reference.
///
/// For the owning wrapper that can construct loops, see [`LoopRc`].
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
#[repr(transparent)]
pub struct Loop(crate::sys::pw_loop);

impl Loop {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_loop {
		&self.0
	}

	/// The loop's `spa_loop_control` interface.
	fn control(&self) -> crate::spa::sys::spa_interface {
		// `pw_loop_new` fails rather than return a loop without its interfaces.
		#[expect(clippy::expect_used, reason = "libpipewire invariant, not daemon input")]
		unsafe { self.0.control.as_ref() }
			.expect("pw_loop has no control")
			.iface
	}

	/// The loop's `spa_loop_utils` interface.
	fn utils(&self) -> crate::spa::sys::spa_interface {
		// `pw_loop_new` fails rather than return a loop without its interfaces.
		#[expect(clippy::expect_used, reason = "libpipewire invariant, not daemon input")]
		unsafe { self.0.utils.as_ref() }.expect("pw_loop has no utils").iface
	}

	/// Return a non-owning pointer valid only for this borrow.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_loop {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	/// Get the file descriptor backing this loop.
	pub fn fd(&self) -> BorrowedFd<'_> {
		unsafe {
			let mut iface = self.control();

			let raw_fd = spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_control_methods,
				get_fd,
			);

			BorrowedFd::borrow_raw(raw_fd)
		}
	}

	/// Enter a loop
	///
	/// Start an iteration of the loop. This function should be called
	/// before calling iterate and is typically used to capture the thread
	/// that this loop will run in.
	///
	/// # Safety
	/// Each call of `enter` must be paired with a call of `leave`.
	pub unsafe fn enter(&self) {
		unsafe {
			let mut iface = self.control();

			spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_control_methods,
				enter,
			)
		}
	}

	/// Leave a loop
	///
	/// Ends the iteration of a loop. This should be called after calling
	/// iterate.
	///
	/// # Safety
	/// Each call of `leave` must be paired with a call of `enter`.
	pub unsafe fn leave(&self) {
		unsafe {
			let mut iface = self.control();

			spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_control_methods,
				leave,
			)
		}
	}

	/// Perform one iteration of the loop.
	///
	/// Timeout must be provided, see [`Timeout`].
	///
	/// This function will block
	/// up to the provided timeout and then dispatch the fds with activity.
	/// Returns the number of dispatched descriptors or a negative error code.
	///
	/// This will automatically call [`Self::enter()`] on the loop before iterating, and [`Self::leave()`] afterwards.
	///
	/// A timeout past `c_int::MAX` milliseconds (about 24 days) waits that long.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`](crate::buffer::Buffer), which events could unmap.
	pub fn iterate(&self, timeout: Timeout) -> i32 {
		struct LeaveGuard<'a>(&'a Loop);

		impl Drop for LeaveGuard<'_> {
			fn drop(&mut self) {
				unsafe {
					self.0.leave();
				}
			}
		}

		let dispatched = unsafe {
			self.enter();

			let _guard = LeaveGuard(self);

			self.iterate_unguarded(timeout)
		};
		// Destroy what this iteration's callbacks dropped, rather than wait for the next one.
		crate::teardown::drain();
		dispatched
	}

	/// A variant of [`iterate()`](`Self::iterate()`) that does not call [`Self::enter()`]  and [`Self::leave()`] on the loop.
	///
	/// # Safety
	/// Before calling this, [`Self::enter()`] must be called, and [`Self::leave()`] must be called afterwards.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`](crate::buffer::Buffer), which events could unmap.
	pub unsafe fn iterate_unguarded(&self, timeout: Timeout) -> i32 {
		crate::buffer::assert_none_dequeued("run a loop");
		unsafe {
			let mut iface = self.control();

			// Past `c_int::MAX` milliseconds (about 24 days), wait that long instead.
			let timeout = c_int::try_from(timeout).unwrap_or(c_int::MAX);

			spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_control_methods,
				iterate,
				timeout
			)
		}
	}

	/// Register some type of IO object with a callback that is called when reading/writing on the IO object
	/// is available.
	///
	/// The specified `event_mask` determines whether to trigger when either input, output, or any of the two is available.
	///
	/// The returned IoSource needs to take ownership of the IO object, but will provide a reference to the callback when called.
	/// A callback that runs the loop again reenters itself, so it gets a shared reference.
	///
	/// A leaked source keeps calling its callback, so the IO object must not borrow:
	///
	/// ```compile_fail,E0597
	/// # use kodecs_pipewire::{loop_::Loop, spa::support::system::IoFlags};
	/// # use std::os::fd::AsFd;
	/// fn leak(loop_: &Loop) {
	///     let file = std::fs::File::open("/dev/null").unwrap();
	///     std::mem::forget(loop_.add_io(file.as_fd(), IoFlags::IN, |_| ()));
	/// }
	/// ```
	///
	/// ```no_run
	/// # use kodecs_pipewire::{loop_::Loop, spa::support::system::IoFlags};
	/// fn leak(loop_: &Loop) {
	///     let file = std::fs::File::open("/dev/null").unwrap();
	///     std::mem::forget(loop_.add_io(file, IoFlags::IN, |_| ()));
	/// }
	/// ```
	///
	/// # Aborts
	/// Aborts the process if PipeWire cannot create the source, such as at `RLIMIT_NOFILE`.
	#[must_use]
	pub fn add_io<I, F>(&self, io: I, event_mask: IoFlags, callback: F) -> IoSource<'_, I>
	where
		I: AsRawFd + 'static,
		F: Fn(&I) + 'static,
		Self: Sized,
	{
		unsafe extern "C" fn call_closure<I>(data: *mut c_void, _fd: RawFd, _mask: u32)
		where
			I: AsRawFd,
		{
			unsafe { dispatch(data, |(io, callback): &IoSourceData<I>| callback(io)) }
		}

		let fd = io.as_raw_fd();
		let data: Rc<IoSourceData<I>> = Rc::new((io, Box::new(callback)));

		let (source, data) = unsafe {
			let mut iface = self.utils();

			let source = spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_utils_methods,
				add_io,
				fd,
				event_mask.bits(),
				// Never let the loop close the fd, this should be handled via `Drop` implementations.
				false,
				Some(call_closure::<I>),
				Rc::as_ptr(&data).cast_mut().cast()
			);

			(source, data)
		};

		let ptr = source_or_abort(source);

		IoSource {
			ptr,
			loop_: self,
			_data: data,
		}
	}

	fn add_source<'a, F, S>(
		&'a self,
		callback: F,
		register: impl FnOnce(*mut crate::spa::sys::spa_interface, *mut c_void) -> *mut crate::spa::sys::spa_source,
		wrap: impl FnOnce(ptr::NonNull<crate::spa::sys::spa_source>, &'a Self, Rc<F>) -> S,
	) -> S {
		let data = Rc::new(callback);
		let mut iface = self.utils();
		let source = register(
			&mut iface as *mut crate::spa::sys::spa_interface,
			Rc::as_ptr(&data).cast_mut().cast(),
		);
		let ptr = source_or_abort(source);
		wrap(ptr, self, data)
	}

	/// Register a callback to be called whenever the loop is idle.
	///
	/// This can be enabled and disabled as needed with the `enabled` parameter,
	/// and also with the `enable` method on the returned source.
	///
	/// # Aborts
	/// Aborts the process if PipeWire cannot create the source, such as at `RLIMIT_NOFILE`.
	#[must_use]
	pub fn add_idle<F>(&self, enabled: bool, callback: F) -> IdleSource<'_>
	where
		F: Fn() + 'static,
	{
		unsafe extern "C" fn call_closure<F: Fn()>(data: *mut c_void) {
			unsafe { dispatch(data, |callback: &F| callback()) }
		}

		self.add_source(
			callback,
			|iface, user_data| unsafe {
				spa_interface_call_method!(
					iface,
					crate::spa::sys::spa_loop_utils_methods,
					add_idle,
					enabled,
					Some(call_closure::<F>),
					user_data
				)
			},
			|ptr, loop_, _data| IdleSource { ptr, loop_, _data },
		)
	}

	/// Register a new event with a callback that is called when the event happens.
	///
	/// The returned [`EventSource`] can be used to trigger the event.
	///
	/// # Aborts
	/// Aborts the process if PipeWire cannot create the source, such as at `RLIMIT_NOFILE`.
	#[must_use]
	pub fn add_event<F>(&self, callback: F) -> EventSource<'_>
	where
		F: Fn() + 'static,
		Self: Sized,
	{
		unsafe extern "C" fn call_closure<F: Fn()>(data: *mut c_void, _count: u64) {
			unsafe { dispatch(data, |callback: &F| callback()) }
		}

		self.add_source(
			callback,
			|iface, user_data| unsafe {
				spa_interface_call_method!(
					iface,
					crate::spa::sys::spa_loop_utils_methods,
					add_event,
					Some(call_closure::<F>),
					user_data
				)
			},
			|ptr, loop_, _data| EventSource { ptr, loop_, _data },
		)
	}

	/// Register a timer with the loop with a callback that is called after the timer expired.
	///
	/// The timer will start out inactive, and the returned [`TimerSource`] can be used to arm the timer, or disarm it again.
	///
	/// The callback will be provided with the number of timer expirations since the callback was last called.
	///
	/// # Aborts
	/// Aborts the process if PipeWire cannot create the source, such as at `RLIMIT_NOFILE`.
	#[must_use]
	pub fn add_timer<F>(&self, callback: F) -> TimerSource<'_>
	where
		F: Fn(u64) + 'static,
		Self: Sized,
	{
		unsafe extern "C" fn call_closure<F: Fn(u64)>(data: *mut c_void, expirations: u64) {
			unsafe { dispatch(data, |callback: &F| callback(expirations)) }
		}

		self.add_source(
			callback,
			|iface, user_data| unsafe {
				spa_interface_call_method!(
					iface,
					crate::spa::sys::spa_loop_utils_methods,
					add_timer,
					Some(call_closure::<F>),
					user_data
				)
			},
			|ptr, loop_, _data| TimerSource { ptr, loop_, _data },
		)
	}

	/// Destroy a source that belongs to this loop.
	///
	/// # Safety
	/// The provided source must belong to this loop.
	unsafe fn destroy_source<S>(&self, source: &S)
	where
		S: IsSource,
		Self: Sized,
	{
		unsafe {
			let mut iface = self.utils();

			spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_utils_methods,
				destroy_source,
				source.as_ptr()
			)
		}
	}
}

/// Timeout for [`Loop::iterate()`]
#[derive(Debug, Clone)]
pub enum Timeout {
	/// Poll ready sources without waiting.
	None,
	/// Wait until an event or error wakes the loop.
	Infinite,
	/// Wait up to this duration, truncated to whole milliseconds and capped by the loop at `i32::MAX` ms.
	Finite(Duration),
}

impl TryFrom<Timeout> for c_int {
	type Error = <u128 as TryInto<c_int>>::Error;
	/// # Errors
	/// This function will return an error if the provided timeout as milliseconds does not fit inside a
	/// `c_int` integer.
	fn try_from(value: Timeout) -> Result<Self, Self::Error> {
		match value {
			Timeout::None => Ok(0),
			Timeout::Infinite => Ok(-1),
			Timeout::Finite(duration) => duration.as_millis().try_into(),
		}
	}
}

/// A registered event source with a borrowed SPA handle.
pub trait IsSource {
	/// Return a valid pointer to a raw `spa_source`.
	fn as_ptr(&self) -> *mut crate::spa::sys::spa_source;
}

type IoSourceData<I> = (I, Box<dyn Fn(&I) + 'static>);

/// A source that can be used to react to IO events.
///
/// This source can be obtained by calling [`add_io`](`Loop::add_io`) on a loop, registering a callback to it.
pub struct IoSource<'l, I>
where
	I: AsRawFd,
{
	ptr: ptr::NonNull<crate::spa::sys::spa_source>,
	loop_: &'l Loop,
	// Shared with every dispatch in progress, so a callback dropping its own source keeps running.
	_data: Rc<IoSourceData<I>>,
}

impl<'l, I> IsSource for IoSource<'l, I>
where
	I: AsRawFd,
{
	fn as_ptr(&self) -> *mut crate::spa::sys::spa_source {
		self.ptr.as_ptr()
	}
}

impl<'l, I> Drop for IoSource<'l, I>
where
	I: AsRawFd,
{
	fn drop(&mut self) {
		unsafe { self.loop_.destroy_source(self) }
	}
}

/// A source that can be used to have a callback called when the loop is idle.
///
/// This source can be obtained by calling [`add_idle`](`Loop::add_idle`) on a loop, registering a callback to it.
pub struct IdleSource<'l> {
	ptr: ptr::NonNull<crate::spa::sys::spa_source>,
	loop_: &'l Loop,
	// Shared with every dispatch in progress, so a callback dropping its own source keeps running.
	_data: Rc<dyn Fn() + 'static>,
}

impl<'l> IdleSource<'l> {
	/// Set the source as enabled or disabled, allowing or preventing the callback from being called.
	pub fn enable(&self, enable: bool) {
		unsafe {
			let mut iface = self.loop_.utils();

			spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_utils_methods,
				enable_idle,
				self.as_ptr(),
				enable
			);
		}
	}
}

impl<'l> IsSource for IdleSource<'l> {
	fn as_ptr(&self) -> *mut crate::spa::sys::spa_source {
		self.ptr.as_ptr()
	}
}

impl<'l> Drop for IdleSource<'l> {
	fn drop(&mut self) {
		unsafe { self.loop_.destroy_source(self) }
	}
}

/// A source that can be used to signal to a loop that an event has occurred.
///
/// This source can be obtained by calling [`add_event`](`Loop::add_event`) on a loop, registering a callback to it.
///
/// By calling [`signal`](`EventSource::signal`) on the `EventSource`, the loop is signaled that the event has occurred.
/// It will then call the callback at the next possible occasion.
pub struct EventSource<'l> {
	ptr: ptr::NonNull<crate::spa::sys::spa_source>,
	loop_: &'l Loop,
	// Shared with every dispatch in progress, so a callback dropping its own source keeps running.
	_data: Rc<dyn Fn() + 'static>,
}

impl<'l> IsSource for EventSource<'l> {
	fn as_ptr(&self) -> *mut crate::spa::sys::spa_source {
		self.ptr.as_ptr()
	}
}

impl<'l> EventSource<'l> {
	/// Signal the loop associated with this source that the event has occurred,
	/// to make the loop call the callback at the next possible occasion.
	pub fn signal(&self) -> SpaResult {
		let res = unsafe {
			let mut iface = self.loop_.utils();

			spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_utils_methods,
				signal_event,
				self.as_ptr()
			)
		};

		SpaResult::from_c(res)
	}
}

impl<'l> Drop for EventSource<'l> {
	fn drop(&mut self) {
		unsafe { self.loop_.destroy_source(self) }
	}
}

/// A source that can be used to have a callback called on a timer.
///
/// This source can be obtained by calling [`add_timer`](`Loop::add_timer`) on a loop, registering a callback to it.
///
/// The timer starts out inactive.
/// You can arm or disarm the timer by calling [`update_timer`](`Self::update_timer`).
pub struct TimerSource<'l> {
	ptr: ptr::NonNull<crate::spa::sys::spa_source>,
	loop_: &'l Loop,
	// Shared with every dispatch in progress, so a callback dropping its own source keeps running.
	_data: Rc<dyn Fn(u64) + 'static>,
}

impl<'l> TimerSource<'l> {
	/// Arm or disarm the timer.
	///
	/// The timer will be called the next time after the provided `value` duration.
	/// After that, the timer will be repeatedly called again at the specified `interval`.
	///
	/// If `interval` is `None` or zero, the timer will only be called once. \
	/// If `value` is `None` or zero, the timer will be disabled.
	///
	/// Durations past [`libc::time_t::MAX`] seconds saturate to it.
	pub fn update_timer(&self, value: Option<Duration>, interval: Option<Duration>) -> SpaResult {
		fn duration_to_timespec(duration: Duration) -> crate::spa::sys::timespec {
			// Some 32-bit systems e.g. musl add padding fields for 64-bit time compatibility
			let mut timespec = unsafe { std::mem::MaybeUninit::<crate::spa::sys::timespec>::zeroed().assume_init() };

			timespec.tv_sec = duration.as_secs().try_into().unwrap_or(libc::time_t::MAX);

			// Below one billion, so it fits `tv_nsec` on every target.
			timespec.tv_nsec = duration.subsec_nanos() as _;

			timespec
		}

		let value = duration_to_timespec(value.unwrap_or_default());
		let interval = duration_to_timespec(interval.unwrap_or_default());

		let res = unsafe {
			let mut iface = self.loop_.utils();

			spa_interface_call_method!(
				&mut iface as *mut crate::spa::sys::spa_interface,
				crate::spa::sys::spa_loop_utils_methods,
				update_timer,
				self.as_ptr(),
				&value as *const _ as *mut _,
				&interval as *const _ as *mut _,
				false
			)
		};

		SpaResult::from_c(res)
	}
}

impl<'l> IsSource for TimerSource<'l> {
	fn as_ptr(&self) -> *mut crate::spa::sys::spa_source {
		self.ptr.as_ptr()
	}
}

impl<'l> Drop for TimerSource<'l> {
	fn drop(&mut self) {
		unsafe { self.loop_.destroy_source(self) }
	}
}
