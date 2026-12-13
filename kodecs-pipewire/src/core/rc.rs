// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::{
	ffi::{CStr, CString},
	ops::Deref,
	ptr,
	rc::{Rc, Weak},
};

use crate::spa::spa_interface_call_method;

use crate::{
	Error,
	proxy::{Proxy, ProxyT},
	registry::RegistryRc,
};

use super::{Core, CoreBox};

#[derive(Debug)]
struct CoreRcInner {
	core: CoreBox<'static>,
	// Store the context here, so that the context is not dropped before the core,
	// which may lead to undefined behaviour. Rusts drop order of struct fields
	// (from top to bottom) ensures that this is always destroyed _after_ the core.
	_context: crate::context::ContextRc,
}

/// Reference counting smart pointer providing shared ownership of a PipeWire [core](super).
///
/// For the non-owning variant, see [`CoreWeak`].
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
#[derive(Debug, Clone)]
pub struct CoreRc {
	inner: Rc<CoreRcInner>,
}

impl CoreRc {
	/// Take ownership of a connected core.
	///
	/// # Safety
	/// `ptr` must be a live `pw_core` that `context` created and nothing else owns.
	pub unsafe fn from_raw(ptr: ptr::NonNull<crate::sys::pw_core>, context: crate::context::ContextRc) -> Self {
		let core = unsafe { CoreBox::from_raw(ptr) };

		Self {
			inner: Rc::new(CoreRcInner {
				core,
				_context: context,
			}),
		}
	}

	/// Create a new object on the PipeWire server from a factory.
	///
	/// You will need to specify what type you are expecting to be constructed by either using type inference or the
	/// turbofish syntax.
	///
	/// # Parameters
	/// - `factory_name` the name of the factory to use
	/// - `properties` extra properties that the new object will have
	///
	/// # Returns
	/// One of:
	/// - `Ok(P)` on success, where `P` is the newly created object
	/// - `Err(Error::InteriorNul)` if `factory_name` or `P`'s type name holds a NUL byte
	/// - `Err(Error::CreationFailed)` if the object could not be created
	/// - `Err(Error::WrongProxyType)` if the created type does not match the type `P` that the user is trying to create
	///
	/// `P` names the proxy type, such as a [`ProxyT`] for `link-factory`'s links. The proxy holds
	/// this core, so it stays connected while the proxy lives. The request does not wait for a server reply.
	///
	/// # Panics
	/// Panics if a custom `P` supplies an unknown interface with no client version.
	pub fn create_object<P: ProxyT>(
		&self,
		factory_name: &str,
		properties: &impl AsRef<crate::spa::utils::dict::DictRef>,
	) -> Result<P, Error> {
		self.create_object_cstr(&CString::new(factory_name)?, properties)
	}

	/// Like [`create_object`](Self::create_object) with a C factory name. Returns a proxy without
	/// waiting for the server, or an error for an invalid interface name, failed creation or type mismatch.
	///
	/// # Panics
	/// Panics if a custom `P` supplies an unknown interface with no client version.
	pub fn create_object_cstr<P: ProxyT>(
		&self,
		factory_name: &CStr,
		properties: &impl AsRef<crate::spa::utils::dict::DictRef>,
	) -> Result<P, Error> {
		let type_ = P::type_();
		let type_str = CString::new(type_.to_string())?;

		let res = unsafe {
			spa_interface_call_method!(
				self.as_raw_ptr(),
				crate::sys::pw_core_methods,
				create_object,
				factory_name.as_ptr(),
				type_str.as_ptr(),
				type_.client_version(),
				properties.as_ref().as_raw_ptr(),
				0
			)
		};

		let ptr = ptr::NonNull::new(res.cast()).ok_or(Error::CreationFailed)?;

		// SAFETY: this core made the new proxy, which nothing else owns.
		unsafe { Proxy::new(ptr, self.clone()) }.downcast().map_err(|(_, e)| e)
	}

	/// Make a weak reference that does not keep the object alive.
	pub fn downgrade(&self) -> CoreWeak {
		let weak = Rc::downgrade(&self.inner);
		CoreWeak { weak }
	}

	/// Request the registry, retaining this core. Returns `CreationFailed` if no proxy is created.
	/// Register a listener before driving the loop to receive the initial globals.
	pub fn get_registry_rc(&self) -> Result<RegistryRc, Error> {
		unsafe {
			let registry = spa_interface_call_method!(
				self.as_raw_ptr(),
				crate::sys::pw_core_methods,
				get_registry,
				crate::sys::PW_VERSION_REGISTRY,
				0
			);
			let registry = ptr::NonNull::new(registry).ok_or(Error::CreationFailed)?;
			Ok(RegistryRc::from_raw(registry, self.clone()))
		}
	}
}

impl Deref for CoreRc {
	type Target = Core;

	fn deref(&self) -> &Self::Target {
		self.inner.core.deref()
	}
}

impl AsRef<Core> for CoreRc {
	fn as_ref(&self) -> &Core {
		self.deref()
	}
}

/// Non-owning reference to a [core](super) managed by [`CoreRc`].
///
/// The core can be accessed by calling [`upgrade`](Self::upgrade).
pub struct CoreWeak {
	weak: Weak<CoreRcInner>,
}

impl CoreWeak {
	/// Acquire a strong reference, or return `None` if the last owner has dropped.
	pub fn upgrade(&self) -> Option<CoreRc> {
		self.weak.upgrade().map(|inner| CoreRc { inner })
	}
}
