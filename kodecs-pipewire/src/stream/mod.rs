// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Streams are higher-level objects providing a convenient way to send and receive data streams to/from PipeWire.
//!
//! This module contains wrappers for [`pw_stream`](crate::sys::pw_stream) and related itmes.

use crate::buffer::{Buffer, assert_none_dequeued};
use crate::listener::{Registration, dispatch};
use crate::spa::utils::result::SpaResult;
use crate::{error::Error, properties::PropertiesBox};
use bitflags::bitflags;
use std::{
	cell::{Cell, RefCell},
	collections::HashMap,
	ffi::{CStr, CString},
	fmt::Debug,
	mem, os, ptr,
};

/// How far a stream's `connect` got, which libpipewire does not expose.
#[derive(Clone, Copy, PartialEq)]
enum Node {
	/// `connect` is running and emitting events, and may not have created the node yet.
	Connecting,
	/// `connect` created the node, which `is_driving`, `trigger_process`, `flush`, and
	/// `set_control` dereference. Only an output stream's planes are mapped writable.
	Created { output: bool },
	/// The stream is being destroyed, which disconnects it and emits events first.
	Destroying,
}

thread_local! {
	// Streams that are connecting, connected, or being destroyed. Streams are !Send, so each
	// lives on one thread's map.
	static NODES: RefCell<HashMap<*mut crate::sys::pw_stream, Node>> = RefCell::default();
	// The innermost of the streams whose own callbacks are running on this thread, linked
	// through the `Calling` guards. A const cell has no destructor, so thread exit leaves it.
	static CALLING: Cell<*const Calling> = const { Cell::new(ptr::null()) };
}

fn node(stream: *mut crate::sys::pw_stream) -> Option<Node> {
	// A thread-local owner dropping during thread exit can find the map gone, with nothing in it.
	NODES
		.try_with(|nodes| nodes.borrow().get(&stream).copied())
		.ok()
		.flatten()
}

fn set_node(stream: *mut crate::sys::pw_stream, node: Option<Node>) {
	let _ = NODES.try_with(|nodes| match node {
		Some(node) => nodes.borrow_mut().insert(stream, node),
		None => nodes.borrow_mut().remove(&stream),
	});
}

/// Mark a stream as being destroyed, so its events cannot connect it again, until [`forget_node`].
pub(crate) fn destroying(stream: *mut crate::sys::pw_stream) {
	set_node(stream, Some(Node::Destroying));
}

/// Forget a stream's node, before `disconnect` frees it or after `destroy` has.
pub(crate) fn forget_node(stream: *mut crate::sys::pw_stream) {
	set_node(stream, None);
}

/// Whether one of this stream's own callbacks is running on this thread.
fn calling(stream: *mut crate::sys::pw_stream) -> bool {
	let mut next = CALLING.get();
	// SAFETY: every linked guard is alive, since each unlinks itself when dropped, innermost first.
	while let Some(guard) = unsafe { next.as_ref() } {
		if guard.stream == stream {
			return true;
		}
		next = guard.outer;
	}
	false
}

/// Marks one of a stream's callbacks running until dropped, which guards drop innermost first.
struct Calling {
	stream: *mut crate::sys::pw_stream,
	outer: *const Calling,
}

impl Drop for Calling {
	fn drop(&mut self) {
		CALLING.set(self.outer);
	}
}

/// Dispatch a stream event to `data`'s callbacks, on the thread that registered them, with the
/// stream marked as calling until their environment, which `f` may release, is gone.
///
/// # Safety
/// As [`dispatch`], for a [`ListenerLocalCallbacks`].
unsafe fn call<D, R>(data: *mut os::raw::c_void, f: impl FnOnce(&ListenerLocalCallbacks<D>) -> R) -> R {
	let callbacks = data.cast_const().cast::<ListenerLocalCallbacks<D>>();
	// SAFETY: the registration holding the callbacks is alive while PipeWire dispatches to them,
	// and these fields never change.
	let (owner, stream) = unsafe { ((*callbacks).owner, (*callbacks).stream) };
	if std::thread::current().id() != owner {
		// A node on a data loop would run these `!Send` callbacks on its thread. `connect`
		// refuses one, so this is a backstop.
		eprintln!("kodecs-pipewire: a stream callback ran off its thread; refuse non-main node loops");
		std::process::abort();
	}
	let calling = Calling {
		stream: stream.as_ptr(),
		outer: CALLING.get(),
	};
	// Linked at its final address: it stays in this frame until it drops and unlinks.
	CALLING.set(&calling);
	unsafe { dispatch(data, f) }
}

/// libpipewire's `EBUSY`, for a stream that is busy connecting, connected, or emitting events.
fn busy() -> Error {
	crate::spa::utils::result::Error::new(libc::EBUSY).into()
}

/// `EINVAL`, as `set_control` returns, for more params than libpipewire's `u32` count holds.
fn too_many() -> Error {
	crate::spa::utils::result::Error::new(libc::EINVAL).into()
}

/// `ENOTCONN`, for a call that needs the node `connect` creates.
fn not_connected() -> Error {
	crate::spa::utils::result::Error::new(libc::ENOTCONN).into()
}

mod box_;
pub(crate) use box_::*;
mod rc;
pub use rc::*;

/// Connection and processing state of a stream.
#[derive(Debug, PartialEq)]
pub enum StreamState {
	/// The stream failed, with a diagnostic message.
	Error(String),
	/// No connection to the graph.
	Unconnected,
	/// Connection or format negotiation is in progress.
	Connecting,
	/// Connected but not processing buffers.
	Paused,
	/// Transferring buffers.
	Streaming,
}

impl StreamState {
	pub(crate) fn from_raw(state: crate::sys::pw_stream_state, error: *const os::raw::c_char) -> Self {
		match state {
			crate::sys::PW_STREAM_STATE_UNCONNECTED => StreamState::Unconnected,
			crate::sys::PW_STREAM_STATE_CONNECTING => StreamState::Connecting,
			crate::sys::PW_STREAM_STATE_PAUSED => StreamState::Paused,
			crate::sys::PW_STREAM_STATE_STREAMING => StreamState::Streaming,
			_ => StreamState::Error(unsafe { crate::lossy(error) }.into_owned()),
		}
	}
}

/// Stream timing information, updated every graph cycle.
///
/// Obtained from [`Stream::time()`].
/// The [`now`](Self::now) field holds the timestamp of the last update;
/// compare it with `pw_stream_get_nsec()` to interpolate the current position.
///
/// Use the reported rate to convert ticks and delay to seconds.
///
/// For a detailed description, see [`pw_time`'s documentation](https://docs.pipewire.org/structpw__time.html#details).
#[repr(transparent)]
pub struct Time(crate::sys::pw_time);

impl Clone for Time {
	fn clone(&self) -> Self {
		Self(crate::sys::pw_time { ..self.0 })
	}
}

impl Time {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_time {
		&self.0
	}

	/// The monotonic timestamp (in nanoseconds) of this report.
	pub fn now(&self) -> i64 {
		self.0.now
	}

	/// The rate of `ticks` and `delay`, usually expressed as 1/samplerate.
	pub fn rate(&self) -> crate::spa::utils::Fraction {
		self.0.rate
	}

	/// Monotonically increasing stream position in ticks.
	pub fn ticks(&self) -> u64 {
		self.0.ticks
	}

	/// Delay to device in ticks, including all filters on the path. Can be
	/// negative.
	///
	/// Convert to seconds using `delay * rate.num / rate.denom`.
	pub fn delay(&self) -> i64 {
		self.0.delay
	}

	/// Sum of queued `pw_buffer.size` fields, in units chosen by the producer (often audio frames).
	pub fn queued(&self) -> u64 {
		self.0.queued
	}

	/// Extra frames buffered in the resampler.
	pub fn buffered(&self) -> u64 {
		self.0.buffered
	}

	/// Number of buffers currently queued.
	pub fn queued_buffers(&self) -> u32 {
		self.0.queued_buffers
	}

	/// Number of buffers available to dequeue.
	pub fn avail_buffers(&self) -> u32 {
		self.0.avail_buffers
	}
}

impl Debug for Time {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Time")
			.field("now", &self.now())
			.field("rate", &self.rate())
			.field("ticks", &self.ticks())
			.field("delay", &self.delay())
			.field("queued", &self.queued())
			.field("buffered", &self.buffered())
			.field("queued_buffers", &self.queued_buffers())
			.field("avail_buffers", &self.avail_buffers())
			.finish()
	}
}

/// Transparent wrapper around a [stream](self).
///
/// This does not own the underlying object and is usually seen behind a `&` reference.
///
/// For the owning wrapper that can construct streams, see [`StreamRc`].
///
/// For an explanation of these, see [Smart pointers to PipeWire
/// objects](crate#smart-pointers-to-pipewire-objects).
#[repr(transparent)]
pub struct Stream(crate::sys::pw_stream);

impl Stream {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_stream {
		&self.0
	}

	/// Return a non-owning pointer valid only for this borrow.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_stream {
		ptr::addr_of!(self.0).cast_mut()
	}

	/// Add a local listener builder
	///
	/// The listener can be leaked with [`mem::forget`] and keep receiving events, so its user
	/// data must not borrow:
	///
	/// ```compile_fail,E0597
	/// # use kodecs_pipewire::stream::Stream;
	/// fn leak(stream: &Stream) {
	///     let frames = 0u32;
	///     let listener = stream.add_local_listener_with_user_data(&frames).register();
	///     std::mem::forget(listener);
	/// }
	/// ```
	///
	/// Owned data is fine:
	///
	/// ```no_run
	/// # use kodecs_pipewire::stream::Stream;
	/// fn leak(stream: &Stream) {
	///     let frames = 0u32;
	///     let listener = stream.add_local_listener_with_user_data(frames).register();
	///     std::mem::forget(listener);
	/// }
	/// ```
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_local_listener_with_user_data<D: 'static>(&self, user_data: D) -> ListenerLocalBuilder<'_, D> {
		ListenerLocalBuilder {
			stream: self,
			callbacks: ListenerLocalCallbacks::with_user_data(user_data, ptr::NonNull::from(&self.0)),
		}
	}

	/// Add a local listener builder. User data is initialized with its default value
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_local_listener<D: Default + 'static>(&self) -> ListenerLocalBuilder<'_, D> {
		self.add_local_listener_with_user_data(Default::default())
	}

	/// Connect the stream
	///
	/// Tries to connect to the node `id` in the given `direction`. If no node
	/// is provided then any suitable node will be used. Callbacks may run before this call returns.
	/// Watch [`ListenerLocalBuilder::state_changed`] for completion and later errors.
	/// More than `u32::MAX` parameter PODs returns `EINVAL`.
	///
	/// Fails with [`Error::UnsupportedFlags`] for flags [`StreamFlags`] does not define, such
	/// as PipeWire's `RT_PROCESS`, which would run the `!Send` process callback on another thread.
	/// Fails with `ENOTSUP` for the same reason when PipeWire 1.1 or later puts the stream's node
	/// on a data loop instead of the main loop, as `node.loop.class` can ask from the stream's
	/// properties or PipeWire's `stream.rules` or `node.rules`. Fails with `EBUSY` while
	/// connected, from a callback this call emits, or while the stream is being destroyed.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	// FIXME: high-level API for params
	pub fn connect(
		&self,
		direction: crate::spa::utils::Direction,
		id: Option<u32>,
		flags: StreamFlags,
		params: &mut [&crate::spa::pod::Pod],
	) -> Result<(), Error> {
		assert_none_dequeued("connect a stream");
		if !StreamFlags::all().contains(flags) {
			return Err(Error::UnsupportedFlags);
		}
		// libpipewire 0.3 builds a second node over a connected stream's first.
		if node(self.as_raw_ptr()).is_some() {
			return Err(busy());
		}
		let mut raw = raw_pods(params);
		let len = u32::try_from(raw.len()).map_err(|_| too_many())?;
		// libpipewire emits events while it builds the node, and a callback disconnecting
		// then would free the node it goes on to use.
		set_node(self.as_raw_ptr(), Some(Node::Connecting));
		let r = unsafe {
			crate::loaded().pw_stream_connect(
				self.as_raw_ptr(),
				direction.as_raw(),
				id.unwrap_or(crate::constants::ID_ANY),
				flags.bits(),
				raw.as_mut_ptr(),
				len,
			)
		};

		let r = SpaResult::from_c(r).into_sync_result();
		if let Err(error) = r {
			forget_node(self.as_raw_ptr());
			return Err(error.into());
		}
		let output = direction == crate::spa::utils::Direction::Output;
		set_node(self.as_raw_ptr(), Some(Node::Created { output }));
		// Only the built node knows its loop, since `node.rules` changes the node's properties and
		// not the stream's. It cannot run before the loop dispatches the daemon's replies, so
		// disconnecting now is in time.
		if !self.on_main_loop() {
			forget_node(self.as_raw_ptr());
			unsafe { crate::loaded().pw_stream_disconnect(self.as_raw_ptr()) };
			return Err(unsupported_loop());
		}
		Ok(())
	}

	/// Whether the connected stream's node, and so its callbacks, runs on its context's main loop.
	fn on_main_loop(&self) -> bool {
		// PipeWire before 1.1 has neither the getter nor per-node loops, and runs every
		// callback of a stream without `RT_PROCESS` on the main loop.
		let Some(data_loop) = crate::loader::stream_get_data_loop() else {
			return true;
		};
		let api = crate::loaded();
		// SAFETY: the stream is live, and its core and context outlive it.
		unsafe {
			let context = api.pw_core_get_context(api.pw_stream_get_core(self.as_raw_ptr()));
			data_loop(self.as_raw_ptr()) == api.pw_context_get_main_loop(context)
		}
	}

	/// Fail with `ENOTCONN` unless `connect` created the node.
	fn require_node(&self) -> Result<(), Error> {
		match node(self.as_raw_ptr()) {
			Some(Node::Created { .. }) => Ok(()),
			_ => Err(not_connected()),
		}
	}

	/// Submit new parameter PODs. Returns `EINVAL` for more than `u32::MAX` entries or propagates a PipeWire error.
	///
	/// Call from the `param_changed` callback to negotiate a new set of
	/// parameters for the stream.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	// FIXME: high-level API for params
	pub fn update_params(&self, params: &mut [&crate::spa::pod::Pod]) -> Result<(), Error> {
		assert_none_dequeued("update stream params");
		let mut raw = raw_pods(params);
		let len = u32::try_from(raw.len()).map_err(|_| too_many())?;
		let r = unsafe { crate::loaded().pw_stream_update_params(self.as_raw_ptr(), raw.as_mut_ptr(), len) };

		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	/// Request activation or deactivation, propagating any PipeWire error.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn set_active(&self, active: bool) -> Result<(), Error> {
		assert_none_dequeued("activate a stream");
		let r = unsafe { crate::loaded().pw_stream_set_active(self.as_raw_ptr(), active) };

		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	/// Take a Buffer from the Stream
	///
	/// Removes a buffer from the stream. If this is an input stream the buffer
	/// will contain data ready to process. If this is an output stream it can
	/// be filled. [`Process::dequeue_buffer`] is the safe form.
	///
	/// # Safety
	///
	/// The pointer returned could be NULL if no buffer is available. The buffer
	/// should be returned to the stream once processing is complete. Its data stays
	/// mapped only until the stream disconnects, renegotiates, or is destroyed, which
	/// can happen whenever the loop iterates.
	pub unsafe fn dequeue_raw_buffer(&self) -> *mut crate::sys::pw_buffer {
		unsafe { crate::loaded().pw_stream_dequeue_buffer(self.as_raw_ptr()) }
	}

	/// Return a Buffer to the Stream
	///
	/// Give back a buffer once processing is complete. Use this to queue up a
	/// frame for an output stream, or return the buffer to the pool ready to
	/// receive new data for an input stream.
	///
	/// # Safety
	///
	/// The buffer pointer should be one obtained from this stream instance by
	/// a call to [Self::dequeue_raw_buffer()].
	pub unsafe fn queue_raw_buffer(&self, buffer: *mut crate::sys::pw_buffer) {
		unsafe {
			crate::loaded().pw_stream_queue_buffer(self.as_raw_ptr(), buffer);
		}
	}

	/// Disconnect the stream
	///
	/// Fails with `EBUSY` from a callback [`connect`](Self::connect) emits, or from one of this
	/// stream's own callbacks, since libpipewire goes on using the node after emitting them.
	/// Dropping the stream's last owner there destroys it once the callback returns instead.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`], which disconnecting would unmap.
	pub fn disconnect(&self) -> Result<(), Error> {
		assert_none_dequeued("disconnect a stream");
		if matches!(node(self.as_raw_ptr()), Some(Node::Connecting | Node::Destroying)) || calling(self.as_raw_ptr()) {
			return Err(busy());
		}
		forget_node(self.as_raw_ptr());
		let r = unsafe { crate::loaded().pw_stream_disconnect(self.as_raw_ptr()) };

		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	/// Put the stream in its error state with a negative errno `res`, such as `-libc::EIO`.
	///
	/// # Errors
	/// [`Error::InteriorNul`] when `error` holds a NUL byte, and `EINVAL` when `res` is not
	/// negative, which libpipewire would ignore.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn set_error(&self, res: i32, error: &str) -> Result<(), Error> {
		self.set_error_cstr(res, &CString::new(error)?)
	}

	/// Put the stream in its error state with a negative errno `res` and a C string message.
	///
	/// # Errors
	/// `EINVAL` when `res` is not negative, which libpipewire would ignore.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn set_error_cstr(&self, res: i32, error: &CStr) -> Result<(), Error> {
		assert_none_dequeued("set a stream error");
		if res >= 0 {
			return Err(crate::spa::utils::result::Error::new(libc::EINVAL).into());
		}
		unsafe {
			// The message is a printf format; route it through `%s` so `%` stays literal.
			(crate::loaded().pw_stream_set_error)(self.as_raw_ptr(), res, c"%s".as_ptr(), error.as_ptr());
		}
		Ok(())
	}

	/// Request a flush without waiting for playback. When `drain` is `true`, the `drained` callback will
	/// be called when all data is played or recorded.
	///
	/// Fails with `ENOTCONN` until [`connect`](Self::connect) succeeds.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn flush(&self, drain: bool) -> Result<(), Error> {
		assert_none_dequeued("flush a stream");
		// libpipewire 0.3 sends the flush to the node without checking it exists.
		self.require_node()?;
		let r = unsafe { crate::loaded().pw_stream_flush(self.as_raw_ptr(), drain) };

		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	/// Set control values in the units of control `id`. Pass an empty slice to reset.
	/// Fails with `ENOTCONN` before connection or `EINVAL` above `u32::MAX` values.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn set_control(&self, id: u32, values: &[f32]) -> Result<(), Error> {
		assert_none_dequeued("set a stream control");
		let n_values = u32::try_from(values.len()).map_err(|_| crate::spa::utils::result::Error::new(libc::EINVAL))?;
		// libpipewire 0.3 sets the control on the node without checking it exists.
		self.require_node()?;
		// PipeWire's debug log reads `values[0]` even when resetting with no values.
		let reset = [0.0];
		let storage = if values.is_empty() { &reset[..] } else { values };
		let r = unsafe {
			(crate::loaded().pw_stream_set_control)(
				self.as_raw_ptr(),
				id,
				n_values,
				storage.as_ptr() as *mut f32,
				// Further `id, n_values, values` triples follow until a zero id.
				0 as std::ffi::c_uint,
			)
		};
		SpaResult::from_c(r).into_sync_result()?;
		Ok(())
	}

	// getters

	/// Get the name of the stream.
	pub fn name(&self) -> String {
		unsafe { crate::lossy(crate::loaded().pw_stream_get_name(self.as_raw_ptr())) }.into_owned()
	}

	/// Get the current state of the stream.
	pub fn state(&self) -> StreamState {
		let mut error: *const std::os::raw::c_char = ptr::null();
		let state = unsafe { crate::loaded().pw_stream_get_state(self.as_raw_ptr(), (&mut error) as *mut *const _) };
		StreamState::from_raw(state, error)
	}

	/// Copy the stream's properties, which connecting and PipeWire's updates change.
	pub fn properties(&self) -> PropertiesBox {
		unsafe {
			let props = crate::loaded().pw_stream_get_properties(self.as_raw_ptr());
			// libpipewire returns the stream's own properties, which live as long as it.
			#[expect(clippy::expect_used, reason = "libpipewire invariant, not daemon input")]
			let props = ptr::NonNull::new(props.cast_mut()).expect("stream properties is NULL");
			props.cast::<crate::properties::Properties>().as_ref().to_owned()
		}
	}

	/// Get the node ID of the stream.
	pub fn node_id(&self) -> u32 {
		unsafe { crate::loaded().pw_stream_get_node_id(self.as_raw_ptr()) }
	}

	/// Whether the stream drives the graph, `false` until [`connect`](Self::connect) succeeds.
	pub fn is_driving(&self) -> bool {
		// PipeWire 1.x reads the node `connect` creates without checking it exists.
		self.require_node().is_ok() && unsafe { crate::loaded().pw_stream_is_driving(self.as_raw_ptr()) }
	}

	/// Start a graph cycle, failing with `ENOTCONN` until [`connect`](Self::connect) succeeds.
	///
	/// # Panics
	/// While this thread borrows a dequeued [`Buffer`].
	pub fn trigger_process(&self) -> Result<(), Error> {
		assert_none_dequeued("trigger a stream");
		// PipeWire 1.x reads the node `connect` creates without checking it exists.
		self.require_node()?;
		let r = unsafe { crate::loaded().pw_stream_trigger_process(self.as_raw_ptr()) };

		SpaResult::from_c(r).into_result()?;
		Ok(())
	}

	/// Query the time on the stream.
	///
	/// The time reported by this function is updated every graph cycle, usually
	/// from the process callback. Values such as `ticks` and `delay` are
	/// meaningful when used together with `now`: use `pw_stream_get_nsec()` to
	/// get the current timestamp and interpolate.
	///
	/// This query is RT-safe and returns a SPA error if PipeWire cannot report timing.
	pub fn time(&self) -> Result<Time, Error> {
		unsafe {
			let mut time = mem::MaybeUninit::<crate::sys::pw_time>::zeroed();

			let r = crate::loaded().pw_stream_get_time_n(
				self.as_raw_ptr(),
				time.as_mut_ptr(),
				mem::size_of::<crate::sys::pw_time>(),
			);

			SpaResult::from_c(r).into_result()?;
			Ok(Time(time.assume_init()))
		}
	}
}

/// `ENOTSUP`, for a stream whose node would run off the main loop.
fn unsupported_loop() -> Error {
	crate::spa::utils::result::Error::new(libc::ENOTSUP).into()
}

/// The C array of pod pointers: `&Pod` is a fat pointer over the pod's bytes.
fn raw_pods(params: &[&crate::spa::pod::Pod]) -> Vec<*const crate::spa::sys::spa_pod> {
	params.iter().map(|pod| pod.as_raw_ptr().cast_const()).collect()
}

type StateChangedCB<D> = dyn Fn(&Stream, &D, StreamState, StreamState);
type ControlInfoCB<D> = dyn Fn(&Stream, &D, u32, *const crate::sys::pw_stream_control);
type IoChangedCB<D> = dyn Fn(&Stream, &D, u32, *mut os::raw::c_void, u32);
type ParamChangedCB<D> = dyn Fn(&Stream, &D, u32, Option<&crate::spa::pod::Pod>);
type BufferCB<D> = dyn Fn(&Stream, &D, *mut crate::sys::pw_buffer);
type ProcessCB<D> = dyn Fn(&Process<'_>, &D);
type DrainedCB<D> = dyn Fn(&Stream, &D);

// `Fn` and shared user data, because a callback that calls back into its stream, such as
// `disconnect` emitting `state_changed`, reenters this listener.
struct ListenerLocalCallbacks<D> {
	state_changed: Option<Box<StateChangedCB<D>>>,
	control_info: Option<Box<ControlInfoCB<D>>>,
	io_changed: Option<Box<IoChangedCB<D>>>,
	param_changed: Option<Box<ParamChangedCB<D>>>,
	add_buffer: Option<Box<BufferCB<D>>>,
	remove_buffer: Option<Box<BufferCB<D>>>,
	process: Option<Box<ProcessCB<D>>>,
	drained: Option<Box<DrainedCB<D>>>,
	user_data: D,
	// Events stop when the stream is destroyed, so this is live whenever a callback runs.
	stream: ptr::NonNull<crate::sys::pw_stream>,
	// The thread that registered the callbacks, the only one they may run on.
	owner: std::thread::ThreadId,
}

impl<D> ListenerLocalCallbacks<D> {
	fn with_user_data(user_data: D, stream: ptr::NonNull<crate::sys::pw_stream>) -> Self {
		ListenerLocalCallbacks {
			process: None,
			drained: None,
			add_buffer: None,
			control_info: None,
			io_changed: None,
			param_changed: None,
			remove_buffer: None,
			state_changed: None,
			user_data,
			stream,
			owner: std::thread::current().id(),
		}
	}

	fn stream(&self) -> &Stream {
		// SAFETY: see `stream`.
		unsafe { self.stream.cast().as_ref() }
	}

	fn events(&self) -> crate::sys::pw_stream_events {
		unsafe extern "C" fn on_state_changed<D>(
			data: *mut os::raw::c_void,
			old: crate::sys::pw_stream_state,
			new: crate::sys::pw_stream_state,
			error: *const os::raw::c_char,
		) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					let old = StreamState::from_raw(old, error);
					let new = StreamState::from_raw(new, error);
					if let Some(cb) = &state.state_changed {
						cb(state.stream(), &state.user_data, old, new)
					}
				})
			}
		}

		unsafe extern "C" fn on_control_info<D>(
			data: *mut os::raw::c_void,
			id: u32,
			control: *const crate::sys::pw_stream_control,
		) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					if let Some(cb) = &state.control_info {
						cb(state.stream(), &state.user_data, id, control)
					}
				})
			}
		}

		unsafe extern "C" fn on_io_changed<D>(
			data: *mut os::raw::c_void,
			id: u32,
			area: *mut os::raw::c_void,
			size: u32,
		) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					if let Some(cb) = &state.io_changed {
						cb(state.stream(), &state.user_data, id, area, size)
					}
				})
			}
		}

		unsafe extern "C" fn on_param_changed<D>(
			data: *mut os::raw::c_void,
			id: u32,
			param: *const crate::spa::sys::spa_pod,
		) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					let param = (!param.is_null()).then(|| crate::spa::pod::Pod::from_raw(param));
					if let Some(cb) = &state.param_changed {
						cb(state.stream(), &state.user_data, id, param)
					}
				})
			}
		}

		unsafe extern "C" fn on_add_buffer<D>(data: *mut os::raw::c_void, buffer: *mut crate::sys::pw_buffer) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					if let Some(cb) = &state.add_buffer {
						cb(state.stream(), &state.user_data, buffer)
					}
				})
			}
		}

		unsafe extern "C" fn on_remove_buffer<D>(data: *mut os::raw::c_void, buffer: *mut crate::sys::pw_buffer) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					if let Some(cb) = &state.remove_buffer {
						cb(state.stream(), &state.user_data, buffer)
					}
				})
			}
		}

		unsafe extern "C" fn on_process<D>(data: *mut os::raw::c_void) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					let process = Process { stream: state.stream() };
					if let Some(cb) = &state.process {
						cb(&process, &state.user_data)
					}
				})
			}
		}

		unsafe extern "C" fn on_drained<D>(data: *mut os::raw::c_void) {
			unsafe {
				call(data, |state: &ListenerLocalCallbacks<D>| {
					if let Some(cb) = &state.drained {
						cb(state.stream(), &state.user_data)
					}
				})
			}
		}

		// SAFETY: a zeroed table has no callbacks; version and the set ones follow.
		let mut events: crate::sys::pw_stream_events = unsafe { mem::zeroed() };
		events.version = crate::sys::PW_VERSION_STREAM_EVENTS;
		if self.state_changed.is_some() {
			events.state_changed = Some(on_state_changed::<D>);
		}
		if self.control_info.is_some() {
			events.control_info = Some(on_control_info::<D>);
		}
		if self.io_changed.is_some() {
			events.io_changed = Some(on_io_changed::<D>);
		}
		if self.param_changed.is_some() {
			events.param_changed = Some(on_param_changed::<D>);
		}
		if self.add_buffer.is_some() {
			events.add_buffer = Some(on_add_buffer::<D>);
		}
		if self.remove_buffer.is_some() {
			events.remove_buffer = Some(on_remove_buffer::<D>);
		}
		if self.process.is_some() {
			events.process = Some(on_process::<D>);
		}
		if self.drained.is_some() {
			events.drained = Some(on_drained::<D>);
		}
		events
	}
}

/// The stream inside its [`process`](ListenerLocalBuilder::process) callback, the only place
/// a [`Buffer`] can be dequeued.
///
/// It dereferences to the [`Stream`]. A buffer cannot leave the callback, since PipeWire unmaps
/// buffers whenever the loop runs on:
///
/// ```compile_fail,E0521
/// # use kodecs_pipewire::{buffer::Buffer, stream::Stream};
/// # use std::cell::RefCell;
/// fn keep(stream: &Stream, kept: &'static RefCell<Option<Buffer<'static>>>) {
///     let _listener = stream
///         .add_local_listener::<()>()
///         .process(|stream, _| *kept.borrow_mut() = stream.dequeue_buffer())
///         .register();
/// }
/// ```
///
/// Reading it in the callback is fine:
///
/// ```no_run
/// # use kodecs_pipewire::{buffer::Buffer, stream::Stream};
/// # use std::cell::RefCell;
/// fn keep(stream: &Stream, kept: &'static RefCell<Option<u64>>) {
///     let _listener = stream
///         .add_local_listener::<()>()
///         .process(|stream, _| *kept.borrow_mut() = stream.dequeue_buffer().map(|b| b.requested()))
///         .register();
/// }
/// ```
pub struct Process<'a> {
	stream: &'a Stream,
}

impl Process<'_> {
	/// Take a buffer without waiting, returning `None` if none is available.
	/// Read capture data or fill playback data and set its chunk size in bytes.
	/// Dropping the buffer queues it back to the stream.
	///
	/// While any dequeued buffer is borrowed, this thread cannot disconnect or mutate a stream,
	/// or run a loop, any of which could unmap it; those calls panic instead.
	pub fn dequeue_buffer(&self) -> Option<Buffer<'_>> {
		// libpipewire 0.3 maps an input stream's planes read-only, whatever their flags say.
		let writable = node(self.stream.as_raw_ptr()) == Some(Node::Created { output: true });
		// SAFETY: the buffer is dequeued from this stream and borrows it only inside this callback.
		unsafe { Buffer::from_raw(self.stream.dequeue_raw_buffer(), self.stream, writable) }
	}
}

impl std::ops::Deref for Process<'_> {
	type Target = Stream;

	fn deref(&self) -> &Stream {
		self.stream
	}
}

/// A builder for registering stream event callbacks.
///
/// Use [`Stream::add_local_listener`] or [`Stream::add_local_listener_with_user_data`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a [`StreamListener`].
///
/// # Examples
/// ```
/// # use kodecs_pipewire::stream::Stream;
/// # use kodecs_pipewire::spa::pod::Pod;
/// # fn example(stream: Stream) {
/// let stream_listener = stream.add_local_listener::<()>()
///     .state_changed(|_stream, _user_data, old, new| println!("Stream state changed from {old:?} to {new:?}"))
///     .control_info(|_stream, _user_data, id, control| println!("Stream control info: id {id}, control {control:?}"))
///     .io_changed(|_stream, _user_data, id, area, size| println!("Stream IO change: IO type {id}, area {area:?}, size {size}"))
///     .param_changed(|_stream, _user_data, id, param| println!("Stream param change: id {id}, param {:?}",
///         param.map(Pod::as_bytes)))
///     .add_buffer(|_stream, _user_data, buffer| println!("Stream buffer added {buffer:?}"))
///     .remove_buffer(|_stream, _user_data, buffer| println!("Stream buffer removed {buffer:?}"))
///     .process(|stream, _user_data| {
///         println!("Stream can be processed");
///         let buf = stream.dequeue_buffer();
///         // Produce or consume data using the buffer
///         // The buffer is enqueued back to the stream when it's dropped
///     })
///     .drained(|_stream, _user_data| println!("Stream is drained"))
///     .register();
/// # }
/// ```
///
/// Callbacks share their user data, since a callback that calls back into its stream reenters
/// the listener, so mutable state needs a cell:
///
/// ```compile_fail,E0594
/// # use kodecs_pipewire::stream::Stream;
/// fn count(stream: &Stream) {
///     let _listener = stream
///         .add_local_listener_with_user_data(0u32)
///         .process(|_, frames| *frames += 1)
///         .register();
/// }
/// ```
///
/// ```no_run
/// # use kodecs_pipewire::stream::Stream;
/// # use std::cell::Cell;
/// fn count(stream: &Stream) {
///     let _listener = stream
///         .add_local_listener_with_user_data(Cell::new(0u32))
///         .process(|_, frames| frames.set(frames.get() + 1))
///         .register();
/// }
/// ```
pub struct ListenerLocalBuilder<'a, D> {
	stream: &'a Stream,
	callbacks: ListenerLocalCallbacks<D>,
}

impl<'a, D> ListenerLocalBuilder<'a, D> {
	/// Set the stream `state_changed` event callback of the listener.
	///
	/// This event is emitted when the stream state changes.
	///
	/// # Callback parameters
	/// `stream`: The stream  
	/// `data`: User data  
	/// `old`: Old stream state  
	/// `new`: New stream state
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::stream::Stream;
	/// # fn example(stream: Stream) {
	/// let stream_listener = stream.add_local_listener::<()>()
	///     .state_changed(|_stream, _user_data, old, new| println!("Stream state changed from {old:?} to {new:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn state_changed<F>(mut self, callback: F) -> Self
	where
		F: Fn(&Stream, &D, StreamState, StreamState) + 'static,
	{
		self.callbacks.state_changed = Some(Box::new(callback));
		self
	}

	/// Set the stream `control_info` event callback of the listener.
	///
	/// This event is emitted when there is information about a control.
	///
	/// # Callback parameters
	/// `stream`: The stream  
	/// `user_data`: User data  
	/// `id`: Type of the control  
	/// `control`: The control
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::stream::Stream;
	/// # fn example(stream: Stream) {
	/// let stream_listener = stream.add_local_listener::<()>()
	///     .control_info(|_stream, _user_data, id, _control| println!("Stream control info {id}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn control_info<F>(mut self, callback: F) -> Self
	where
		F: Fn(&Stream, &D, u32, *const crate::sys::pw_stream_control) + 'static,
	{
		self.callbacks.control_info = Some(Box::new(callback));
		self
	}

	/// Set the stream `io_changed` event callback of the listener.
	///
	/// This event is emitted when IO is changed on the stream.
	///
	/// # Callback parameters
	/// `stream`: The stream  
	/// `user_data`: User data  
	/// `id`: Type of the IO area  
	/// `area`: The IO area  
	/// `size`: The IO area size in bytes
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::stream::Stream;
	/// # fn example(stream: Stream) {
	/// let stream_listener = stream.add_local_listener::<()>()
	///     .io_changed(|_stream, _user_data, id, _area, size| println!("Stream IO change: IO type {id}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn io_changed<F>(mut self, callback: F) -> Self
	where
		F: Fn(&Stream, &D, u32, *mut os::raw::c_void, u32) + 'static,
	{
		self.callbacks.io_changed = Some(Box::new(callback));
		self
	}

	/// Set the stream `param_changed` event callback of the listener.
	///
	/// This event is emitted when a param is changed.
	///
	/// # Callback parameters
	/// `stream`: The stream  
	/// `user_data`: User data  
	/// `id`: Type of the param  
	/// `param`: Borrowed POD for this callback, or `None` when cleared
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::stream::Stream;
	/// # use kodecs_pipewire::spa::pod::Pod;
	/// # fn example(stream: Stream) {
	/// let stream_listener = stream.add_local_listener::<()>()
	///     .param_changed(|_stream, _user_data, id, param| println!("Stream param change: id {id}, param {:?}",
	///         param.map(Pod::as_bytes)))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn param_changed<F>(mut self, callback: F) -> Self
	where
		F: Fn(&Stream, &D, u32, Option<&crate::spa::pod::Pod>) + 'static,
	{
		self.callbacks.param_changed = Some(Box::new(callback));
		self
	}

	/// Set the stream `add_buffer` event callback of the listener.
	///
	/// This event is emitted when a buffer was added for this stream.
	///
	/// # Callback parameters
	/// `stream`: The stream  
	/// `user_data`: User data  
	/// `buffer`: Stream-owned pointer. Do not free it or use it after removal.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::stream::Stream;
	/// # fn example(stream: Stream) {
	/// let stream_listener = stream.add_local_listener::<()>()
	///     .add_buffer(|_stream, _user_data, buffer| println!("Stream buffer added {buffer:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn add_buffer<F>(mut self, callback: F) -> Self
	where
		F: Fn(&Stream, &D, *mut crate::sys::pw_buffer) + 'static,
	{
		self.callbacks.add_buffer = Some(Box::new(callback));
		self
	}

	/// Set the stream `remove_buffer` event callback of the listener.
	///
	/// This event is emitted when a buffer was removed for this stream.
	///
	/// # Callback parameters
	/// `stream`: The stream  
	/// `user_data`: User data  
	/// `buffer`: Stream-owned pointer. Do not free it or use it after removal.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::stream::Stream;
	/// # fn example(stream: Stream) {
	/// let stream_listener = stream.add_local_listener::<()>()
	///     .remove_buffer(|_stream, _user_data, buffer| println!("Stream buffer removed {buffer:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn remove_buffer<F>(mut self, callback: F) -> Self
	where
		F: Fn(&Stream, &D, *mut crate::sys::pw_buffer) + 'static,
	{
		self.callbacks.remove_buffer = Some(Box::new(callback));
		self
	}

	/// Set the stream `process` event callback of the listener.
	///
	/// This event is emitted when a buffer can be queued (for playback streams) or dequeued (for capture streams).
	///
	/// Runs on the main loop. Use [`Process::dequeue_buffer`] here and finish with the
	/// buffer before returning. Blocking here delays the next cycle.
	///
	/// # Callback parameters
	/// `stream`: The stream  
	/// `user_data`: User data
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::stream::Stream;
	/// # fn example(stream: Stream) {
	/// let stream_listener = stream.add_local_listener::<()>()
	///     .process(|stream, _user_data| {
	///         println!("Stream can be processed");
	///         let buf = stream.dequeue_buffer();
	///         // Produce or consume data using the buffer
	///         // The buffer is enqueued back to the stream when it's dropped
	///     })
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn process<F>(mut self, callback: F) -> Self
	where
		F: Fn(&Process<'_>, &D) + 'static,
	{
		self.callbacks.process = Some(Box::new(callback));
		self
	}

	/// Set the stream `drained` event callback of the listener.
	///
	/// This event is emitted when the stream is drained.
	///
	/// # Callback parameters
	/// `stream`: The stream  
	/// `user_data`: User data
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::stream::Stream;
	/// # fn example(stream: Stream) {
	/// let stream_listener = stream.add_local_listener::<()>()
	///     .drained(|_stream, _user_data| println!("Stream is drained"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn drained<F>(mut self, callback: F) -> Self
	where
		F: Fn(&Stream, &D) + 'static,
	{
		self.callbacks.drained = Some(Box::new(callback));
		self
	}

	/// Register the callbacks on this thread. Currently always returns `Ok`.
	pub fn register(self) -> Result<StreamListener<D>, Error> {
		let events = self.callbacks.events();
		let stream = self.stream.as_raw_ptr();
		// SAFETY: the stream dispatches `events` with the callbacks' pointer on this thread, and
		// cleans its hook list when destroyed, which `Registration` observes.
		let registration = unsafe {
			Registration::new(events, self.callbacks, None, |hook, events, data| {
				crate::loaded().pw_stream_add_listener(stream, hook, events, data)
			})
		};
		Ok(StreamListener {
			_registration: registration,
		})
	}
}

/// An owned listener for stream events.
///
/// This is created by [`stream::ListenerLocalBuilder`][ListenerLocalBuilder] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its stream, and a callback may drop it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct StreamListener<D> {
	_registration: Registration<crate::sys::pw_stream_events, ListenerLocalCallbacks<D>>,
}

impl<D> StreamListener<D> {
	/// Stop the listener from receiving any events
	///
	/// Removes the listener registration and cleans up allocated resources.
	pub fn unregister(self) {
		// do nothing, drop will clean up.
	}

	#[cfg(test)]
	pub(crate) fn linked(&self) -> bool {
		self._registration.linked()
	}
}

bitflags! {
	/// Extra flags that can be used in [`Stream::connect()`]
	///
	/// PipeWire's `RT_PROCESS` is left out: it would run the `!Send` process callback on the
	/// realtime thread.
	///
	/// ```compile_fail,E0599
	/// let _ = kodecs_pipewire::stream::StreamFlags::RT_PROCESS;
	/// ```
	///
	/// ```
	/// let _ = kodecs_pipewire::stream::StreamFlags::DRIVER;
	/// ```
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct StreamFlags: crate::sys::pw_stream_flags {
		/// Ask the session manager to connect a suitable peer.
		const AUTOCONNECT = crate::sys::PW_STREAM_FLAG_AUTOCONNECT;
		/// Start inactive until [`Stream::set_active`] enables processing.
		const INACTIVE = crate::sys::PW_STREAM_FLAG_INACTIVE;
		/// Map buffers into memory where the backing storage permits it.
		const MAP_BUFFERS = crate::sys::PW_STREAM_FLAG_MAP_BUFFERS;
		/// Drive graph cycles from this stream.
		const DRIVER = crate::sys::PW_STREAM_FLAG_DRIVER;
		/// Disable automatic format conversion.
		const NO_CONVERT = crate::sys::PW_STREAM_FLAG_NO_CONVERT;
		/// Request exclusive access to the target.
		const EXCLUSIVE = crate::sys::PW_STREAM_FLAG_EXCLUSIVE;
		/// Do not reconnect automatically when the target disappears.
		const DONT_RECONNECT = crate::sys::PW_STREAM_FLAG_DONT_RECONNECT;
		/// Have the application allocate storage in the add-buffer callback.
		const ALLOC_BUFFERS = crate::sys::PW_STREAM_FLAG_ALLOC_BUFFERS;
		/// Schedule output only when [`Stream::trigger_process`] is called.
		const TRIGGER = crate::sys::PW_STREAM_FLAG_TRIGGER;
	}
}
