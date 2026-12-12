//! Streaming value types.
mod direction;
pub use direction::Direction;
pub mod dict;
pub mod result;
pub use crate::spa::sys::spa_fraction as Fraction;
pub use crate::spa::sys::spa_hook_list as HookList;
pub use crate::spa::sys::spa_point as Point;
pub use crate::spa::sys::spa_rectangle as Rectangle;
pub use crate::spa::sys::spa_region as Region;
use bitflags::bitflags;
pub use result::SpaResult as Result;
use std::os::raw::c_uint;

use crate::spa::pod::CanonicalFixedSizedPod;

/// An enumerated value in a pod
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct Id(pub u32);

/// A file descriptor in a pod
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
#[repr(transparent)]
pub struct Fd(pub i64);

#[derive(Debug, Eq, PartialEq, Clone)]
/// the flags and choice of a choice pod.
pub struct Choice<T: CanonicalFixedSizedPod>(pub ChoiceFlags, pub ChoiceEnum<T>);

bitflags! {
	/// [`Choice`] flags
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct ChoiceFlags: u32 {
		// no flags defined yet but we need at least one to keep bitflags! happy
		#[doc(hidden)]
		const _FAKE = 1;
	}
}

#[derive(Debug, PartialEq, Eq, Clone)]
/// a choice in a pod.
pub enum ChoiceEnum<T: CanonicalFixedSizedPod> {
	/// no choice.
	None(T),
	/// range.
	Range {
		/// default value.
		default: T,
		/// minimum value.
		min: T,
		/// maximum value.
		max: T,
	},
	/// range with step.
	Step {
		/// default value.
		default: T,
		/// minimum value.
		min: T,
		/// maximum value.
		max: T,
		/// step.
		step: T,
	},
	/// list.
	Enum {
		/// default value.
		default: T,
		/// alternative values.
		alternatives: Vec<T>,
	},
	/// flags.
	Flags {
		/// default value.
		default: T,
		/// possible flags.
		flags: Vec<T>,
	},
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct SpaTypes(pub c_uint);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl SpaTypes {
	/* Basic types */
	pub const None: Self = Self(crate::spa::sys::SPA_TYPE_None);
	pub const Bool: Self = Self(crate::spa::sys::SPA_TYPE_Bool);
	pub const Id: Self = Self(crate::spa::sys::SPA_TYPE_Id);
	pub const Int: Self = Self(crate::spa::sys::SPA_TYPE_Int);
	pub const Long: Self = Self(crate::spa::sys::SPA_TYPE_Long);
	pub const Float: Self = Self(crate::spa::sys::SPA_TYPE_Float);
	pub const Double: Self = Self(crate::spa::sys::SPA_TYPE_Double);
	pub const String: Self = Self(crate::spa::sys::SPA_TYPE_String);
	pub const Bytes: Self = Self(crate::spa::sys::SPA_TYPE_Bytes);
	pub const Rectangle: Self = Self(crate::spa::sys::SPA_TYPE_Rectangle);
	pub const Fraction: Self = Self(crate::spa::sys::SPA_TYPE_Fraction);
	pub const Bitmap: Self = Self(crate::spa::sys::SPA_TYPE_Bitmap);
	pub const Array: Self = Self(crate::spa::sys::SPA_TYPE_Array);
	pub const Struct: Self = Self(crate::spa::sys::SPA_TYPE_Struct);
	pub const Object: Self = Self(crate::spa::sys::SPA_TYPE_Object);
	pub const Sequence: Self = Self(crate::spa::sys::SPA_TYPE_Sequence);
	pub const Pointer: Self = Self(crate::spa::sys::SPA_TYPE_Pointer);
	pub const Fd: Self = Self(crate::spa::sys::SPA_TYPE_Fd);
	pub const Choice: Self = Self(crate::spa::sys::SPA_TYPE_Choice);
	pub const Pod: Self = Self(crate::spa::sys::SPA_TYPE_Pod);

	/* Pointers */
	pub const PointerBuffer: Self = Self(crate::spa::sys::SPA_TYPE_POINTER_Buffer);
	pub const PointerMeta: Self = Self(crate::spa::sys::SPA_TYPE_POINTER_Meta);
	pub const PointerDict: Self = Self(crate::spa::sys::SPA_TYPE_POINTER_Dict);

	/* Events */
	pub const EventDevice: Self = Self(crate::spa::sys::SPA_TYPE_EVENT_Device);
	pub const EventNode: Self = Self(crate::spa::sys::SPA_TYPE_EVENT_Node);

	/* Commands */
	pub const CommandDevice: Self = Self(crate::spa::sys::SPA_TYPE_COMMAND_Device);
	pub const CommandNode: Self = Self(crate::spa::sys::SPA_TYPE_COMMAND_Node);

	/* Objects */
	pub const ObjectParamPropInfo: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_PropInfo);
	pub const ObjectParamProps: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_Props);
	pub const ObjectParamFormat: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_Format);
	pub const ObjectParamBuffers: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamBuffers);
	pub const ObjectParamMeta: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamMeta);
	pub const ObjectParamIO: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamIO);
	pub const ObjectParamProfile: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamProfile);
	pub const ObjectParamPortConfig: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamPortConfig);
	pub const ObjectParamRoute: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamRoute);
	pub const ObjectProfiler: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_Profiler);
	pub const ObjectParamLatency: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamLatency);
	pub const ObjectParamProcessLatency: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamProcessLatency);

	/* vendor extensions */
	pub const VendorPipeWire: Self = Self(crate::spa::sys::SPA_TYPE_VENDOR_PipeWire);

	pub const VendorOther: Self = Self(crate::spa::sys::SPA_TYPE_VENDOR_Other);

	/// Obtain a [`SpaTypes`] from a raw `c_uint` variant.
	pub fn from_raw(raw: c_uint) -> Self {
		Self(raw)
	}

	/// Get the raw [`c_uint`] representing this `SpaTypes`.
	pub fn as_raw(&self) -> c_uint {
		self.0
	}
}

pub mod hook {
	use crate::spa::sys::spa_hook;
	/// Unlink a listener and notify the owner at its registered address.
	///
	/// # Safety
	/// The hook must be live and either unlinked and zeroed or linked into a
	/// valid list exclusively accessible on this thread. Remove it only once.
	pub unsafe fn remove(hook: *mut spa_hook) {
		unsafe {
			let link = (*hook).link;
			if !link.prev.is_null() {
				(*link.prev).next = link.next;
				(*link.next).prev = link.prev;
			}
			if let Some(removed) = (*hook).removed {
				removed(hook);
			}
		}
	}
}
