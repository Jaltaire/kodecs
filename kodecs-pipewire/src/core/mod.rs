// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! The core singleton object used in communication with a PipeWire instance.
//!
//! This module contains wrappers for [`pw_core`](crate::sys::pw_core) and related items.

use bitflags::bitflags;
use libc::{c_char, c_void};
use std::{borrow::Cow, fmt, mem, ptr};

use crate::Error;
use crate::listener::{Registration, dispatch};
use crate::spa::{
	spa_interface_call_method,
	utils::result::{AsyncSeq, SpaResult},
};

mod box_;
pub(crate) use box_::*;
mod rc;
pub use rc::*;

/// Object ID for the core itself, used for connection-wide requests.
pub const PW_ID_CORE: u32 = crate::sys::PW_ID_CORE;

/// Transparent wrapper around a [core](self).
///
/// This does not own the underlying object and is usually seen behind a `&` reference.
///
/// For the owning wrapper, see [`CoreRc`].
///
/// For an explanation of these, see [Smart pointers to PipeWire
/// objects](crate#smart-pointers-to-pipewire-objects).
#[repr(transparent)]
pub struct Core(crate::sys::pw_core);

impl Core {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_core {
		&self.0
	}

	/// Return a non-owning pointer valid only for this borrow.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_core {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	/// Build callbacks for this thread. Keep the registered listener alive to receive events.
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> ListenerLocalBuilder<'_> {
		ListenerLocalBuilder {
			core: self,
			cbs: ListenerLocalCallbacks::default(),
		}
	}

	/// Request a server round trip without waiting, returning a SPA error if submission fails.
	///
	/// Ask the server to emit the [`done`](ListenerLocalBuilder::done) event. Match it against the returned sequence.
	///
	/// Since methods are handled in-order and events are delivered in-order, this can be used as a barrier
	/// to ensure all previous methods and the resulting events have been handled.
	pub fn sync(&self, seq: i32) -> Result<AsyncSeq, Error> {
		let res = unsafe {
			spa_interface_call_method!(self.as_raw_ptr(), crate::sys::pw_core_methods, sync, PW_ID_CORE, seq)
		};

		let res = SpaResult::from_c(res).into_async_result()?;
		Ok(res)
	}
}

#[derive(Default)]
struct ListenerLocalCallbacks {
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	info: Option<Box<dyn Fn(&Info)>>,
	done: Option<Box<dyn Fn(u32, AsyncSeq)>>,
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	error: Option<Box<dyn Fn(u32, i32, i32, &str)>>, // TODO: return a proper Error enum?
	                                                 // TODO: ping, remove_id, bound_id, add_mem, remove_mem
}

/// A builder for registering core event callbacks.
///
/// Use [`Core::add_listener_local`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a
/// [`core::Listener`](Listener).
///
/// # Examples
/// ```
/// # use kodecs_pipewire::core::Core;
/// # fn example(core: Core) {
/// let core_listener = core.add_listener_local()
///     .info(|info| println!("New core info: {info:?}"))
///     .done(|id, seq| println!("Object {id} received done with seq {seq:?}"))
///     .error(|id, seq, res, message| {
///         println!("Object {id} received error with seq {seq:?}, error code {res} and message {message}")
///     })
///     .register();
/// # }
/// ```
pub struct ListenerLocalBuilder<'a> {
	core: &'a Core,
	cbs: ListenerLocalCallbacks,
}

/// An owned listener for core events.
///
/// This is created by [`core::ListenerLocalBuilder`][ListenerLocalBuilder] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its core, and a callback may drop it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct Listener {
	_registration: Registration<crate::sys::pw_core_events, ListenerLocalCallbacks>,
}

impl Listener {
	/// Stop receiving events by dropping this registration.
	pub fn unregister(self) {
		// Consuming the listener will call drop()
	}
}

impl<'a> ListenerLocalBuilder<'a> {
	/// Set the core `info` event callback of the listener.
	///
	/// This event is emitted when first bound to the core or when the hello method is called.
	///
	/// # Callback parameters
	/// `info`: New core info
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::core::Core;
	/// # fn example(core: Core) {
	/// let core_listener = core.add_listener_local()
	///     .info(|info| println!("New core info: {info:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn info<F>(mut self, info: F) -> Self
	where
		F: Fn(&Info) + 'static,
	{
		self.cbs.info = Some(Box::new(info));
		self
	}

	/// Set the core `done` event callback of the listener.
	///
	/// This event is emitted as a result of a [`sync`](Core::sync) call with the same seq number.
	///
	/// # Callback parameters
	/// `id`: Object where the done event occurred  
	/// `seq`: The seq number passed to the [`sync`](Core::sync) call that emitted this.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::core::Core;
	/// # fn example(core: Core) {
	/// let core_listener = core.add_listener_local()
	///     .done(|id, seq| println!("Object {id} received done with seq {seq:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn done<F>(mut self, done: F) -> Self
	where
		F: Fn(u32, AsyncSeq) + 'static,
	{
		self.cbs.done = Some(Box::new(done));
		self
	}

	/// Set the core `error` event callback of the listener.
	///
	/// This event is emitted when a fatal (non-recoverable) error has occurred. The `id` argument is the proxy object
	/// where the error occurred, most often in response to a request to that object. The message is a brief description of the error, for (debugging) convenience.
	///
	/// This event is usually also emitted on the proxy object with id `id`.
	///
	/// # Callback parameters
	/// `id`: Object where the error occurred  
	/// `seq`: Sequence number that generated the error  
	/// `res`: Error code  
	/// `message`: Error description
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::core::Core;
	/// # fn example(core: Core) {
	/// let core_listener = core.add_listener_local()
	///     .error(|id, seq, res, message| {
	///         println!("Object {id} received error with seq {seq:?}, error code {res} and message {message}")
	///     })
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn error<F>(mut self, error: F) -> Self
	where
		F: Fn(u32, i32, i32, &str) + 'static,
	{
		self.cbs.error = Some(Box::new(error));
		self
	}

	/// Subscribe to events and register any provided callbacks.
	pub fn register(self) -> Listener {
		unsafe extern "C" fn core_events_info(data: *mut c_void, info: *const crate::sys::pw_core_info) {
			unsafe {
				// libpipewire never emits a NULL info, so skipping one costs nothing.
				let Some(info) = ptr::NonNull::new(info.cast_mut()) else {
					return;
				};
				let info = Info::new(info);
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.info {
						cb(&info)
					}
				});
			}
		}

		unsafe extern "C" fn core_events_done(data: *mut c_void, id: u32, seq: i32) {
			unsafe {
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.done {
						cb(id, AsyncSeq::from_raw(seq))
					}
				})
			}
		}

		unsafe extern "C" fn core_events_error(data: *mut c_void, id: u32, seq: i32, res: i32, message: *const c_char) {
			unsafe {
				let message = crate::lossy(message);
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.error {
						cb(id, seq, res, &message)
					}
				})
			}
		}

		let e = unsafe {
			let mut e: crate::sys::pw_core_events = mem::zeroed();
			e.version = crate::sys::PW_VERSION_CORE_EVENTS;

			if self.cbs.info.is_some() {
				e.info = Some(core_events_info);
			}
			if self.cbs.done.is_some() {
				e.done = Some(core_events_done);
			}
			if self.cbs.error.is_some() {
				e.error = Some(core_events_error);
			}

			e
		};

		let ptr = self.core.as_raw_ptr();
		// SAFETY: a core begins with its proxy, which dispatches `e` with the callbacks' pointer
		// on this thread. The proxy reference keeps the core's memory until the hook unlinks.
		let registration = unsafe {
			Registration::new(e, self.cbs, ptr::NonNull::new(ptr.cast()), |hook, events, data| {
				spa_interface_call_method!(
					ptr,
					crate::sys::pw_core_methods,
					add_listener,
					hook.cast(),
					events,
					data
				);
			})
		};

		Listener {
			_registration: registration,
		}
	}
}

/// Core information borrowed for the duration of an info callback.
/// Text replaces invalid UTF-8 and maps null pointers to empty strings.
pub struct Info {
	ptr: ptr::NonNull<crate::sys::pw_core_info>,
}

impl Info {
	fn new(info: ptr::NonNull<crate::sys::pw_core_info>) -> Self {
		Self { ptr: info }
	}

	/// Core object ID.
	pub fn id(&self) -> u32 {
		unsafe { self.ptr.as_ref().id }
	}

	/// Cookie identifying this server instance.
	pub fn cookie(&self) -> u32 {
		unsafe { self.ptr.as_ref().cookie }
	}

	/// User running the server.
	pub fn user_name(&self) -> Cow<'_, str> {
		unsafe { crate::lossy(self.ptr.as_ref().user_name) }
	}

	/// Host running the server.
	pub fn host_name(&self) -> Cow<'_, str> {
		unsafe { crate::lossy(self.ptr.as_ref().host_name) }
	}

	/// Server version string.
	pub fn version(&self) -> Cow<'_, str> {
		unsafe { crate::lossy(self.ptr.as_ref().version) }
	}

	/// Name of the remote core.
	pub fn name(&self) -> Cow<'_, str> {
		unsafe { crate::lossy(self.ptr.as_ref().name) }
	}

	/// Fields updated by this event.
	pub fn change_mask(&self) -> ChangeMask {
		let mask = unsafe { self.ptr.as_ref().change_mask };
		ChangeMask::from_bits_retain(mask)
	}

	/// Server properties, if supplied in this event.
	pub fn props(&self) -> Option<&crate::spa::utils::dict::DictRef> {
		let props_ptr: *mut crate::spa::utils::dict::DictRef = unsafe { self.ptr.as_ref().props.cast() };

		ptr::NonNull::new(props_ptr).map(|ptr| unsafe { ptr.as_ref() })
	}
}

impl fmt::Debug for Info {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("CoreInfo")
			.field("id", &self.id())
			.field("cookie", &self.cookie())
			.field("user-name", &self.user_name())
			.field("host-name", &self.host_name())
			.field("version", &self.version())
			.field("name", &self.name())
			.field("change-mask", &self.change_mask())
			.field("props", &self.props())
			.finish()
	}
}

bitflags! {
	/// Fields updated in a core info event.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct ChangeMask: u64 {
		/// Core properties changed.
		const PROPS = crate::sys::PW_CORE_CHANGE_MASK_PROPS as u64;
	}
}
