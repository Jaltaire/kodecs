// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! The registry is a singleton object that keeps track of global objects on the PipeWire instance.
//!
//! Global objects typically represent an actual object in PipeWire (for example, a module or node) or they are singleton objects such as the core.
//!
//! When a client creates a registry object, the registry object will emit a global event for each global currently in the registry.
//! Globals come and go as a result of device hotplugs or reconfiguration or other events, and the registry will send
//! out [`global`](self::ListenerLocalBuilder::global) and [`global_remove`](self::ListenerLocalBuilder::global_remove) events to keep the client up to date with the changes. To mark the end of the initial
//! burst of events, the client can use the [`Core::sync`](crate::core::Core::sync) method immediately after getting the registry from the core.
//!
//! A client can bind to a global object by using [`bind`](RegistryRc::bind). This creates a client-side proxy that lets the
//! object emit events to the client and lets the client invoke methods on the object. See
//! [`proxy`](crate::proxy).
//!
//! Clients can also change the permissions of the global objects that they can see. This is interesting when you want to
//! configure a pipewire session before handing it to another application. You can, for example, hide certain existing
//! or new objects or limit the access permissions on an object.
//!
//! This module contains wrappers for [`pw_registry`](crate::sys::pw_registry) and related items.

use libc::{c_char, c_void};

use std::{mem, ptr};

use crate::listener::{Registration, dispatch};
use crate::{permissions::PermissionFlags, properties::PropertiesBox, types::ObjectType};

mod box_;
pub(crate) use box_::*;
mod rc;
pub use rc::*;

/// Transparent wrapper around a [registry](self).
///
/// This does not own the underlying object and is usually seen behind a `&` reference.
///
/// For the owning wrapper, see [`RegistryRc`].
///
/// For an explanation of these, see [Smart pointers to PipeWire
/// objects](crate#smart-pointers-to-pipewire-objects).
#[repr(transparent)]
pub struct Registry(crate::sys::pw_registry);

impl Registry {
	/// Borrow the underlying C structure.
	pub fn as_raw(&self) -> &crate::sys::pw_registry {
		&self.0
	}

	/// Return a non-owning pointer valid only for this borrow.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_registry {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	/// Build callbacks for this thread. Keep the registered listener alive to receive events.
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> ListenerLocalBuilder<'_> {
		ListenerLocalBuilder {
			registry: self,
			cbs: ListenerLocalCallbacks::default(),
		}
	}

	/// Request removal of the global ID. The result reports submission errors.
	/// Watch [`ListenerLocalBuilder::global_remove`] for removal.
	///
	/// # Permissions
	/// Requires [`X`](crate::permissions::PermissionFlags::X) permissions on the global.
	pub fn destroy_global(&self, global_id: u32) -> crate::spa::utils::result::SpaResult {
		let result = unsafe {
			crate::spa::spa_interface_call_method!(
				self.as_raw_ptr(),
				crate::sys::pw_registry_methods,
				destroy,
				global_id
			)
		};

		crate::spa::utils::result::SpaResult::from_c(result)
	}
}

type GlobalCallback = dyn Fn(&GlobalObject<&crate::spa::utils::dict::DictRef>);
type GlobalRemoveCallback = dyn Fn(u32);

#[derive(Default)]
struct ListenerLocalCallbacks {
	global: Option<Box<GlobalCallback>>,
	global_remove: Option<Box<GlobalRemoveCallback>>,
}

/// A builder for registering registry event callbacks.
///
/// Use [`Registry::add_listener_local`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a
/// [`registry::Listener`](Listener).
///
/// # Examples
/// ```
/// # use kodecs_pipewire::registry::Registry;
/// # fn example(registry: Registry) {
/// let registry_listener = registry.add_listener_local()
///     .global(|global| println!("New global: {global:?}"))
///     .global_remove(|id| println!("Global with id {id} was removed"))
///     .register();
/// # }
/// ```
pub struct ListenerLocalBuilder<'a> {
	registry: &'a Registry,
	cbs: ListenerLocalCallbacks,
}

/// An owned listener for registry events.
///
/// This is created by [`registry::ListenerLocalBuilder`](ListenerLocalBuilder) and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its registry, and a callback may drop it.
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct Listener {
	_registration: Registration<crate::sys::pw_registry_events, ListenerLocalCallbacks>,
}

impl<'a> ListenerLocalBuilder<'a> {
	/// Set the registry `global` event callback of the listener.
	///
	/// Called for initial and newly visible globals. Bind here or copy the announcement with
	/// [`GlobalObject::to_owned`] before its borrowed properties expire.
	///
	/// # Callback parameters
	/// `global`: The new global object
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::registry::Registry;
	/// # fn example(registry: Registry) {
	/// let registry_listener = registry.add_listener_local()
	///     .global(|global| println!("New global: {global:?}"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn global<F>(mut self, global: F) -> Self
	where
		F: Fn(&GlobalObject<&crate::spa::utils::dict::DictRef>) + 'static,
	{
		self.cbs.global = Some(Box::new(global));
		self
	}

	/// Set the registry `global_remove` event callback of the listener.
	///
	/// This event is emitted when a global object was removed from the registry. If the client has any bindings to the global, it should destroy those.
	///
	/// # Callback parameters
	/// `id`: The id of the global that was removed
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::registry::Registry;
	/// # fn example(registry: Registry) {
	/// let registry_listener = registry.add_listener_local()
	///     .global_remove(|id| println!("Global with id {id} was removed"))
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn global_remove<F>(mut self, global_remove: F) -> Self
	where
		F: Fn(u32) + 'static,
	{
		self.cbs.global_remove = Some(Box::new(global_remove));
		self
	}

	/// Subscribe to events and register any provided callbacks.
	pub fn register(self) -> Listener {
		unsafe extern "C" fn registry_events_global(
			data: *mut c_void,
			id: u32,
			permissions: u32,
			type_: *const c_char,
			version: u32,
			props: *const crate::spa::sys::spa_dict,
		) {
			unsafe {
				let type_ = crate::lossy(type_);
				let obj = GlobalObject::new(id, permissions, &type_, version, props);
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.global {
						cb(&obj)
					}
				});
			}
		}

		unsafe extern "C" fn registry_events_global_remove(data: *mut c_void, id: u32) {
			unsafe {
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					if let Some(cb) = &cbs.global_remove {
						cb(id)
					}
				})
			}
		}

		let e = unsafe {
			let mut e: crate::sys::pw_registry_events = mem::zeroed();
			e.version = crate::sys::PW_VERSION_REGISTRY_EVENTS;

			if self.cbs.global.is_some() {
				e.global = Some(registry_events_global);
			}
			if self.cbs.global_remove.is_some() {
				e.global_remove = Some(registry_events_global_remove);
			}

			e
		};

		let ptr = self.registry.as_raw_ptr();
		// SAFETY: a registry is a proxy, which dispatches `e` with the callbacks' pointer on this thread.
		let registration = unsafe {
			Registration::new(e, self.cbs, ptr::NonNull::new(ptr.cast()), |hook, events, data| {
				crate::spa::spa_interface_call_method!(
					ptr,
					crate::sys::pw_registry_methods,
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

/// A registry announcement. Call [`to_owned`](Self::to_owned) to keep it beyond the callback.
#[derive(Debug)]
pub struct GlobalObject<P: AsRef<crate::spa::utils::dict::DictRef>> {
	/// Global ID, which the server can reuse after removal.
	pub id: u32,
	/// Access rights granted to this client.
	pub permissions: PermissionFlags,
	/// Interface to request when binding a proxy.
	pub type_: ObjectType,
	/// Highest interface version advertised by the server.
	pub version: u32,
	/// Object properties, if included in the announcement.
	pub props: Option<P>,
}

impl GlobalObject<&crate::spa::utils::dict::DictRef> {
	unsafe fn new(
		id: u32,
		permissions: u32,
		type_: &str,
		version: u32,
		props: *const crate::spa::sys::spa_dict,
	) -> Self {
		unsafe {
			let type_ = ObjectType::from_str(type_);
			let permissions = PermissionFlags::from_bits_retain(permissions);
			let props =
				ptr::NonNull::new(props.cast_mut()).map(|ptr| ptr.cast::<crate::spa::utils::dict::DictRef>().as_ref());

			Self {
				id,
				permissions,
				type_,
				version,
				props,
			}
		}
	}
}

impl<P: AsRef<crate::spa::utils::dict::DictRef>> GlobalObject<P> {
	/// Copy the announcement and its dictionary. The copy does not keep the remote object alive.
	pub fn to_owned(&self) -> GlobalObject<PropertiesBox> {
		GlobalObject {
			id: self.id,
			permissions: self.permissions,
			type_: self.type_.clone(),
			version: self.version,
			props: self
				.props
				.as_ref()
				.map(|props| PropertiesBox::from_dict(props.as_ref())),
		}
	}
}
