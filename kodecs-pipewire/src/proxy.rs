// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Proxy are client side representations of resources that live on a remote PipeWire instance.
//!
//! This module contains wrappers for [`pw_proxy`](crate::sys::pw_proxy) and related items.

use libc::{c_char, c_void};
use std::fmt;
use std::mem;
use std::ptr;

use crate::listener::{Registration, dispatch};
use crate::{Error, core::CoreRc, types::ObjectType};

/// A proxy to a remote object.
///
/// Acts as a client side proxy to an object existing in a remote pipewire instance.
/// The proxy is responsible for converting interface functions invoked by the client to PipeWire messages.
/// Events will call the callbacks registered in listeners.
///
/// It holds its core, whose connection its methods send through, so only
/// [`RegistryRc::bind`](crate::registry::RegistryRc::bind) and
/// [`CoreRc::create_object`] make proxies.
pub struct Proxy {
	ptr: ptr::NonNull<crate::sys::pw_proxy>,
	// Dropped after `Drop` queues or runs the proxy's destroy, which then runs before the core's:
	// disconnecting a core strands its proxies.
	_core: CoreRc,
}

// Wrapper around a proxy pointer
impl Proxy {
	/// # Safety
	/// `ptr` must be a live proxy `core` made, owned by nothing else.
	pub(crate) unsafe fn new(ptr: ptr::NonNull<crate::sys::pw_proxy>, core: CoreRc) -> Self {
		Proxy { ptr, _core: core }
	}

	pub(crate) fn as_ptr(&self) -> *mut crate::sys::pw_proxy {
		self.ptr.as_ptr()
	}

	/// Build callbacks for this thread. Keep the registered listener alive to receive events.
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> ProxyListenerLocalBuilder<'_> {
		ProxyListenerLocalBuilder {
			proxy: self,
			cbs: ListenerLocalCallbacks::default(),
		}
	}

	/// Local proxy ID on this connection, distinct from the global ID.
	pub fn id(&self) -> u32 {
		unsafe { crate::loaded().pw_proxy_get_id(self.as_ptr()) }
	}

	/// Get the type of the proxy as well as its version.
	pub fn get_type(&self) -> (ObjectType, u32) {
		unsafe {
			let mut version = 0;
			let proxy_type = crate::loaded().pw_proxy_get_type(self.as_ptr(), &mut version);
			(ObjectType::from_str(&crate::lossy(proxy_type)), version)
		}
	}

	/// Attempt to downcast the proxy to the provided type.
	///
	/// The downcast will fail if the type that the proxy represents does not match the provided type. \
	/// In that case, the function returns `(self, Error::WrongProxyType)` so that the proxy is not lost.
	pub(crate) fn downcast<P: ProxyT>(self) -> Result<P, (Self, Error)> {
		// Make sure the proxy we got has the type that is requested
		if P::type_() == self.get_type().0 {
			unsafe { Ok(P::from_proxy_unchecked(self)) }
		} else {
			Err((self, Error::WrongProxyType))
		}
	}
}

impl Drop for Proxy {
	fn drop(&mut self) {
		let ptr = self.ptr;
		// SAFETY: this proxy owned `ptr`, and `destroy` runs outside every callback, before the
		// core's own destroy, which drops after it and queues behind it.
		crate::teardown::destroy(move || unsafe { crate::loaded().pw_proxy_destroy(ptr.as_ptr()) });
	}
}

impl fmt::Debug for Proxy {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let (proxy_type, version) = self.get_type();

		f.debug_struct("Proxy")
			.field("id", &self.id())
			.field("type", &proxy_type)
			.field("version", &version)
			.finish()
	}
}

macro_rules! impl_proxy_wrapper {
	($ty:ty, $object_type:expr) => {
		impl crate::proxy::ProxyT for $ty {
			fn type_() -> crate::types::ObjectType {
				$object_type
			}

			fn upcast(self) -> crate::proxy::Proxy {
				self.proxy
			}

			fn upcast_ref(&self) -> &crate::proxy::Proxy {
				&self.proxy
			}

			unsafe fn from_proxy_unchecked(proxy: crate::proxy::Proxy) -> Self
			where
				Self: Sized,
			{
				Self { proxy }
			}
		}
	};
}
pub(crate) use impl_proxy_wrapper;

/// A typed wrapper around a PipeWire proxy.
pub trait ProxyT {
	// Add Sized restriction on those methods so it can be used as a
	// trait object, see E0038
	/// Interface this wrapper represents.
	fn type_() -> ObjectType
	where
		Self: Sized;

	/// Consume the wrapper and return its proxy, keeping the connection alive.
	fn upcast(self) -> Proxy;
	/// Borrow the underlying proxy.
	fn upcast_ref(&self) -> &Proxy;

	/// Downcast the provided proxy to `Self` without checking that the type matches.
	///
	/// This function should not be used by applications.
	/// If you really do need a way to downcast a proxy to its type, please open an issue.
	///
	/// # Safety
	/// It must be manually ensured that the provided proxy is actually a proxy representing the created type. \
	/// Otherwise, undefined behaviour may occur.
	unsafe fn from_proxy_unchecked(proxy: Proxy) -> Self
	where
		Self: Sized;
}

/// An event registration for a typed proxy.
pub trait Listener {}

/// An owned listener for proxy events.
///
/// This is created by [`ProxyListenerLocalBuilder`] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its proxy, and a callback may drop it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct ProxyListener {
	_registration: Registration<crate::sys::pw_proxy_events, ListenerLocalCallbacks>,
}

impl Listener for ProxyListener {}

#[derive(Default)]
struct ListenerLocalCallbacks {
	destroy: Option<Box<dyn Fn()>>,
	bound: Option<Box<dyn Fn(u32)>>,
	removed: Option<Box<dyn Fn()>>,
	done: Option<Box<dyn Fn(i32)>>,
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	error: Option<Box<dyn Fn(i32, i32, &str)>>, // TODO: return a proper Error enum?
}

/// A builder for registering proxy event callbacks.
///
/// Use [`Proxy::add_listener_local`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a [`ProxyListener`].
///
/// # Examples
/// ```
/// # use kodecs_pipewire::proxy::Proxy;
/// # fn example(proxy: Proxy) {
/// let proxy_listener = proxy.add_listener_local()
///     .destroy(|| println!("Proxy has been destroyed"))
///     .bound(|id| println!("Proxy has been bound to global {id}"))
///     .removed(|| println!("Proxy has been removed"))
///     .done(|seq| println!("Proxy received done with seq {seq}"))
///     .error(|seq, res, message| println!("Proxy error: seq {seq}, error code {res}, message {message}"))
///     .register();
/// # }
/// ```
pub struct ProxyListenerLocalBuilder<'a> {
	proxy: &'a Proxy,
	cbs: ListenerLocalCallbacks,
}

impl<'a> ProxyListenerLocalBuilder<'a> {
	/// Set the proxy `destroy` event callback of the listener.
	///
	/// This event is emitted when the proxy is destroyed.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::proxy::Proxy;
	/// # fn example(proxy: Proxy) {
	/// let proxy_listener = proxy.add_listener_local()
	///     .destroy(|| println!("Proxy has been destroyed"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn destroy<F>(mut self, destroy: F) -> Self
	where
		F: Fn() + 'static,
	{
		self.cbs.destroy = Some(Box::new(destroy));
		self
	}

	/// Set the proxy `bound` event callback of the listener.
	///
	/// This event is emitted when the proxy is bound to a global id.
	///
	/// # Callback parameters
	/// `id`: The global id
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::proxy::Proxy;
	/// # fn example(proxy: Proxy) {
	/// let proxy_listener = proxy.add_listener_local()
	///     .bound(|id| println!("Proxy has been bound to global {id}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn bound<F>(mut self, bound: F) -> Self
	where
		F: Fn(u32) + 'static,
	{
		self.cbs.bound = Some(Box::new(bound));
		self
	}

	/// Set the proxy `removed` event callback of the listener.
	///
	/// This event is emitted when the proxy is removed from the server.
	/// Drop the proxy to free it.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::proxy::Proxy;
	/// # fn example(proxy: Proxy) {
	/// let proxy_listener = proxy.add_listener_local()
	///     .removed(|| println!("Proxy has been removed"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn removed<F>(mut self, removed: F) -> Self
	where
		F: Fn() + 'static,
	{
		self.cbs.removed = Some(Box::new(removed));
		self
	}

	/// Set the proxy `done` event callback of the listener.
	///
	/// This event is emitted as a reply to the sync method.
	///
	/// # Callback parameters
	/// `seq`: The sequence number of the sync call.
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::proxy::Proxy;
	/// # fn example(proxy: Proxy) {
	/// let proxy_listener = proxy.add_listener_local()
	///     .done(|seq| println!("Proxy received done with seq {seq}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn done<F>(mut self, done: F) -> Self
	where
		F: Fn(i32) + 'static,
	{
		self.cbs.done = Some(Box::new(done));
		self
	}

	/// Set the proxy `error` event callback of the listener.
	///
	/// This event is emitted when an error occurs on the proxy.
	///
	/// # Callback parameters
	/// `seq`: Seqeunce number that generated the error  
	/// `res`: Error code  
	/// `message`: Error description
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::proxy::Proxy;
	/// # fn example(proxy: Proxy) {
	/// let proxy_listener = proxy.add_listener_local()
	///     .error(|seq, res, message| println!("Proxy error: seq {seq}, error code {res}, message {message}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn error<F>(mut self, error: F) -> Self
	where
		F: Fn(i32, i32, &str) + 'static,
	{
		self.cbs.error = Some(Box::new(error));
		self
	}

	/// Subscribe to events and register any provided callbacks.
	pub fn register(self) -> ProxyListener {
		unsafe extern "C" fn proxy_destroy(data: *mut c_void) {
			unsafe {
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.destroy {
						cb()
					}
				})
			}
		}

		unsafe extern "C" fn proxy_bound(data: *mut c_void, global_id: u32) {
			unsafe {
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.bound {
						cb(global_id)
					}
				})
			}
		}

		unsafe extern "C" fn proxy_removed(data: *mut c_void) {
			unsafe {
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.removed {
						cb()
					}
				})
			}
		}

		unsafe extern "C" fn proxy_done(data: *mut c_void, seq: i32) {
			unsafe {
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.done {
						cb(seq)
					}
				})
			}
		}

		unsafe extern "C" fn proxy_error(data: *mut c_void, seq: i32, res: i32, message: *const c_char) {
			unsafe {
				let message = crate::lossy(message);
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.error {
						cb(seq, res, &message)
					}
				})
			}
		}

		let e = unsafe {
			let mut e: crate::sys::pw_proxy_events = mem::zeroed();
			e.version = crate::sys::PW_VERSION_PROXY_EVENTS;

			if self.cbs.destroy.is_some() {
				e.destroy = Some(proxy_destroy);
			}

			if self.cbs.bound.is_some() {
				e.bound = Some(proxy_bound);
			}

			if self.cbs.removed.is_some() {
				e.removed = Some(proxy_removed);
			}

			if self.cbs.done.is_some() {
				e.done = Some(proxy_done);
			}

			if self.cbs.error.is_some() {
				e.error = Some(proxy_error);
			}

			e
		};

		let proxy = self.proxy.ptr;
		// SAFETY: the proxy dispatches `e` with the callbacks' pointer on this thread.
		let registration = unsafe {
			Registration::new(e, self.cbs, Some(proxy), |hook, events, data| {
				crate::loaded().pw_proxy_add_listener(proxy.as_ptr(), hook, events, data)
			})
		};
		ProxyListener {
			_registration: registration,
		}
	}
}
