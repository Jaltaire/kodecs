// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Permissions are used to implement [access control](https://docs.pipewire.org/page_access.html) for PipeWire clients.

use bitflags::bitflags;
use std::fmt;

bitflags! {
	/// Access rights for a client on a global object.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct PermissionFlags: u32 {
		/// An object with this permission is visible to the client. The client will receive registry events for the object and can interact with it.
		const R = crate::sys::PW_PERM_R;
		/// An object with this permission can be modified by the client. This is usually done through a method that modifies the state of the object. Usually implies the [`X`](Self::X) permission.
		const W = crate::sys::PW_PERM_W;
		/// An object with this permission allows invoking methods on the object. Some of those methods will only query state, others will modify the object. Modifying the object through one of these methods requires the [`W`](Self::W) permission.
		const X = crate::sys::PW_PERM_X;
		/// An object with this permission can be used as the subject in metadata.
		const M = crate::sys::PW_PERM_M;
		/// Allow linking nodes even when one cannot see the other.
		const L = crate::sys::PW_PERM_L;
	}
}

/// A `Permission` describes (using [`PermissionFlags`]) what the client is allowed to do with the object of id [`id`](Self::id).
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Permission(crate::sys::pw_permission);

impl Permission {
	/// Pair a global object ID with its granted rights.
	pub fn new(id: u32, flags: PermissionFlags) -> Self {
		Self(crate::sys::pw_permission {
			id,
			permissions: flags.bits(),
		})
	}

	/// Global object ID covered by this entry.
	pub fn id(&self) -> u32 {
		self.0.id
	}

	/// Change which global object this entry covers.
	pub fn set_id(&mut self, id: u32) {
		self.0.id = id;
	}

	/// Rights granted by this entry.
	pub fn permission_flags(&self) -> PermissionFlags {
		PermissionFlags::from_bits_retain(self.0.permissions)
	}

	/// Replace the rights granted by this entry.
	pub fn set_permission_flags(&mut self, flags: PermissionFlags) {
		self.0.permissions = flags.bits();
	}
}

impl fmt::Debug for Permission {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Permission")
			.field("id", &self.id())
			.field("permission_flags", &self.permission_flags())
			.finish()
	}
}
