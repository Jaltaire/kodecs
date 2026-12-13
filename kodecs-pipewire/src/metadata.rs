// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::ffi::CString;
use std::os::raw::c_char;
use std::{
	ffi::{CStr, c_void},
	mem, ptr,
};

use crate::listener::{Registration, dispatch};

use crate::spa::spa_interface_call_method;
use crate::{
	proxy::{Listener, Proxy},
	types::ObjectType,
};

/// A [proxy][Proxy] to a metadata.
#[derive(Debug)]
pub struct Metadata {
	proxy: Proxy,
}

crate::proxy::impl_proxy_wrapper!(Metadata, ObjectType::Metadata);

impl Metadata {
	/// Build callbacks for this thread. Keep the registered listener alive to receive events.
	#[must_use = "Use the builder to register event callbacks"]
	pub fn add_listener_local(&self) -> MetadataListenerLocalBuilder<'_> {
		MetadataListenerLocalBuilder {
			metadata: self,
			cbs: ListenerLocalCallbacks::default(),
		}
	}

	/// Request a property update, or remove the key with `value = None`.
	/// Does not wait for the server or report the method status.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) on the metadata.
	/// Also requires [`M`](crate::permissions::PermissionFlags::M) on the `subject` global.
	///
	/// # Errors
	/// Returns `InteriorNul` if any argument contains a NUL byte.
	pub fn set_property(
		&self,
		subject: u32,
		key: &str,
		type_: Option<&str>,
		value: Option<&str>,
	) -> Result<(), crate::Error> {
		let key = CString::new(key)?;
		let type_ = type_.map(CString::new).transpose()?;
		let value = value.map(CString::new).transpose()?;
		self.set_property_cstr(subject, &key, type_.as_deref(), value.as_deref());
		Ok(())
	}

	/// Request a property update, or remove the key with `value = None`.
	/// Does not wait for the server or report the method status.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) on the metadata.
	/// Also requires [`M`](crate::permissions::PermissionFlags::M) on the `subject` global.
	pub fn set_property_cstr(&self, subject: u32, key: &CStr, type_: Option<&CStr>, value: Option<&CStr>) {
		unsafe {
			crate::spa::spa_interface_call_method!(
				self.proxy.as_ptr(),
				crate::sys::pw_metadata_methods,
				set_property,
				subject,
				key.as_ptr() as *const _,
				type_.map_or_else(ptr::null, CStr::as_ptr) as *const _,
				value.map_or_else(ptr::null, CStr::as_ptr) as *const _
			);
		}
	}

	/// Clear all metadata.
	///
	/// # Permissions
	/// Requires [`W`](crate::permissions::PermissionFlags::W) and
	/// [`X`](crate::permissions::PermissionFlags::X) on the metadata.
	pub fn clear(&self) {
		unsafe {
			crate::spa::spa_interface_call_method!(self.proxy.as_ptr(), crate::sys::pw_metadata_methods, clear,);
		}
	}
}

/// An owned listener for metadata events.
///
/// This is created by [`MetadataListenerLocalBuilder`] and will receive events as long as it is alive.
/// When this gets dropped, the listener gets unregistered and no events will be received by it.
/// It may outlive its proxy, and a callback may drop it.
///
/// # Examples
/// ```
/// # use kodecs_pipewire::metadata::Metadata;
/// # fn example(metadata: Metadata) {
/// let metadata_listener = metadata.add_listener_local()
///     .property(|subject, key, type_, value| {
///         println!("Metadata property update: subject {subject}, key {key:?}, type {type_:?}, value {value:?}");
///         0
///     })
///     .register();
/// # }
/// ```
#[must_use = "Listeners unregister themselves when dropped. Keep the listener alive in order to receive events."]
pub struct MetadataListener {
	_registration: Registration<crate::sys::pw_metadata_events, ListenerLocalCallbacks>,
}

impl Listener for MetadataListener {}

#[derive(Default)]
struct ListenerLocalCallbacks {
	#[expect(clippy::type_complexity, reason = "boxed callback signatures")]
	property: Option<Box<dyn Fn(u32, Option<&str>, Option<&str>, Option<&str>) -> i32>>,
}

/// A builder for registering metadata event callbacks.
///
/// Use [`Metadata::add_listener_local`] to create this and register callbacks that will be called when events of interest occur.
/// After adding callbacks, use [`register`](Self::register) to get back a [`MetadataListener`].
/// # Examples
/// ```
/// # use kodecs_pipewire::metadata::Metadata;
/// # fn example(metadata: Metadata) {
/// let metadata_listener = metadata.add_listener_local()
///     .property(|subject, key, type_, value| {
///         println!("Metadata property update: subject {subject}, key {key:?}, type {type_:?}, value {value:?}");
///         0
///     })
///     .register();
/// # }
/// ```
pub struct MetadataListenerLocalBuilder<'meta> {
	metadata: &'meta Metadata,
	cbs: ListenerLocalCallbacks,
}

impl<'meta> MetadataListenerLocalBuilder<'meta> {
	/// Set the metadata `property` event callback of the listener.
	///
	/// # Callback parameters
	/// `subject`, `key`, `type`, `value`.
	///
	/// [`None`] for `key` means removal of all properties.
	/// [`None`] for `value` means removal of property with key `key`.  
	///
	/// # Examples
	/// ```
	/// # use kodecs_pipewire::metadata::Metadata;
	/// # fn example(metadata: Metadata) {
	/// let metadata_listener = metadata.add_listener_local()
	///     .property(|subject, key, type_, value| {
	///         println!("Metadata property update: subject {subject}, key {key:?}, type {type_:?}, value {value:?}");
	///         0
	///     })
	///     .register();
	/// # }
	/// ```
	#[must_use = "Call `.register()` to start receiving events"]
	pub fn property<F>(mut self, property: F) -> Self
	where
		F: Fn(u32, Option<&str>, Option<&str>, Option<&str>) -> i32 + 'static,
	{
		self.cbs.property = Some(Box::new(property));
		self
	}

	/// Subscribe to events and register any provided callbacks.
	pub fn register(self) -> MetadataListener {
		unsafe extern "C" fn metadata_events_property(
			data: *mut c_void,
			subject: u32,
			key: *const c_char,
			type_: *const c_char,
			value: *const c_char,
		) -> i32 {
			unsafe {
				let key = if !key.is_null() {
					Some(CStr::from_ptr(key).to_string_lossy())
				} else {
					None
				};
				let type_ = if !type_.is_null() {
					Some(CStr::from_ptr(type_).to_string_lossy())
				} else {
					None
				};
				let value = if !value.is_null() {
					Some(CStr::from_ptr(value).to_string_lossy())
				} else {
					None
				};
				dispatch(data, |cbs: &ListenerLocalCallbacks| {
					cbs.property
						.as_ref()
						.map_or(0, |cb| cb(subject, key.as_deref(), type_.as_deref(), value.as_deref()))
				})
			}
		}

		let e = unsafe {
			let mut e: crate::sys::pw_metadata_events = mem::zeroed();
			e.version = crate::sys::PW_VERSION_METADATA_EVENTS;

			if self.cbs.property.is_some() {
				e.property = Some(metadata_events_property);
			}

			e
		};

		let proxy = self.metadata.proxy.as_ptr();
		// SAFETY: the proxy dispatches `e` with the callbacks' pointer on this thread.
		let registration = unsafe {
			Registration::new(e, self.cbs, ptr::NonNull::new(proxy), |hook, events, data| {
				spa_interface_call_method!(
					proxy,
					crate::sys::pw_metadata_methods,
					add_listener,
					hook.cast(),
					events,
					data
				);
			})
		};

		MetadataListener {
			_registration: registration,
		}
	}
}
