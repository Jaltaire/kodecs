// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use std::{
	ffi::CString,
	ops::Deref,
	ptr,
	rc::{Rc, Weak},
};

use super::{GlobalObject, Registry, RegistryBox};
use crate::{
	Error,
	proxy::{Proxy, ProxyT},
	types::ObjectType,
};

#[derive(Debug)]
struct RegistryRcInner {
	registry: RegistryBox<'static>,
	// Store the core here, so that the registry is not dropped before the core,
	// which may lead to undefined behaviour. Rusts drop order of struct fields
	// (from top to bottom) ensures that this is always destroyed _after_ the registry.
	_core: crate::core::CoreRc,
}

/// Reference counting smart pointer providing shared ownership of a PipeWire [registry](super).
///
/// For the non-owning variant, see [`RegistryWeak`].
///
/// For an explanation of these, see [Smart pointers to PipeWire objects](crate#smart-pointers-to-pipewire-objects).
#[derive(Debug, Clone)]
pub struct RegistryRc {
	inner: Rc<RegistryRcInner>,
}

impl RegistryRc {
	/// Create a `RegistryRc` by taking ownership of a raw `pw_registry`.
	///
	/// # Safety
	/// The provided pointer must point to a valid, well aligned [`pw_registry`](`crate::sys::pw_registry`).
	///
	/// The raw registry must not be manually destroyed or moved, as the new [`RegistryRc`] takes
	/// ownership of it.
	pub unsafe fn from_raw(ptr: ptr::NonNull<crate::sys::pw_registry>, core: crate::core::CoreRc) -> Self {
		let registry = unsafe { RegistryBox::from_raw(ptr) };

		Self {
			inner: Rc::new(RegistryRcInner { registry, _core: core }),
		}
	}

	/// Bind to a global object.
	///
	/// Bind to the global object and get a proxy to the object. After this call, methods can be sent to the remote global object and events can be received.
	///
	/// Usually this is called in callbacks for the [`global`](super::ListenerLocalBuilder::global) event.
	/// The proxy holds this registry's core, so it stays connected while the proxy lives.
	///
	/// # Errors
	/// Returns [`Error::WrongProxyType`] for unknown or mismatched interfaces and [`Error::NoMemory`]
	/// if PipeWire cannot allocate the proxy. Binding does not wait for the server to reply.
	pub fn bind<T: ProxyT, P: AsRef<crate::spa::utils::dict::DictRef>>(
		&self,
		object: &GlobalObject<P>,
	) -> Result<T, Error> {
		if let ObjectType::Other(_) = object.type_ {
			return Err(Error::WrongProxyType);
		}
		let proxy = unsafe {
			let type_ = CString::new(object.type_.to_str())?;
			let version = object.type_.client_version();

			crate::spa::spa_interface_call_method!(
				self.as_raw_ptr(),
				crate::sys::pw_registry_methods,
				bind,
				object.id,
				type_.as_ptr(),
				version,
				0
			)
		};

		let proxy = ptr::NonNull::new(proxy.cast()).ok_or(Error::NoMemory)?;

		// SAFETY: the registry's core made this new proxy, which nothing else owns.
		unsafe { Proxy::new(proxy, self.inner._core.clone()) }
			.downcast()
			.map_err(|(_, e)| e)
	}

	/// Make a weak reference that does not keep the object alive.
	pub fn downgrade(&self) -> RegistryWeak {
		let weak = Rc::downgrade(&self.inner);
		RegistryWeak { weak }
	}
}

impl Deref for RegistryRc {
	type Target = Registry;

	fn deref(&self) -> &Self::Target {
		self.inner.registry.deref()
	}
}

impl AsRef<Registry> for RegistryRc {
	fn as_ref(&self) -> &Registry {
		self.deref()
	}
}

/// Non-owning reference to a [registry](super) managed by [`RegistryRc`].
///
/// The registry can be accessed by calling [`upgrade`](Self::upgrade).
pub struct RegistryWeak {
	weak: Weak<RegistryRcInner>,
}

impl RegistryWeak {
	/// Acquire a strong reference, or return `None` if the last owner has dropped.
	pub fn upgrade(&self) -> Option<RegistryRc> {
		self.weak.upgrade().map(|inner| RegistryRc { inner })
	}
}
