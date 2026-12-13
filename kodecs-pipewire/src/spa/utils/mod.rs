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
		/// Placeholder bit with no defined SPA meaning. Leave it unset.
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

/// SPA type ID for a POD, interface pointer, command, event or object.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct SpaTypes(pub c_uint);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl SpaTypes {
	/* Basic types */
	/// Empty value.
	pub const None: Self = Self(crate::spa::sys::SPA_TYPE_None);
	/// Boolean stored in a 32-bit word.
	pub const Bool: Self = Self(crate::spa::sys::SPA_TYPE_Bool);
	/// Unsigned 32-bit identifier.
	pub const Id: Self = Self(crate::spa::sys::SPA_TYPE_Id);
	/// Signed 32-bit integer.
	pub const Int: Self = Self(crate::spa::sys::SPA_TYPE_Int);
	/// Signed 64-bit integer.
	pub const Long: Self = Self(crate::spa::sys::SPA_TYPE_Long);
	/// 32-bit floating-point number.
	pub const Float: Self = Self(crate::spa::sys::SPA_TYPE_Float);
	/// 64-bit floating-point number.
	pub const Double: Self = Self(crate::spa::sys::SPA_TYPE_Double);
	/// NUL-terminated string.
	pub const String: Self = Self(crate::spa::sys::SPA_TYPE_String);
	/// Arbitrary byte sequence.
	pub const Bytes: Self = Self(crate::spa::sys::SPA_TYPE_Bytes);
	/// Unsigned width and height.
	pub const Rectangle: Self = Self(crate::spa::sys::SPA_TYPE_Rectangle);
	/// Unsigned numerator and denominator.
	pub const Fraction: Self = Self(crate::spa::sys::SPA_TYPE_Fraction);
	/// Bitmap data.
	pub const Bitmap: Self = Self(crate::spa::sys::SPA_TYPE_Bitmap);
	/// Contiguous elements of one fixed-width type.
	pub const Array: Self = Self(crate::spa::sys::SPA_TYPE_Array);
	/// Ordered sequence of typed fields.
	pub const Struct: Self = Self(crate::spa::sys::SPA_TYPE_Struct);
	/// Typed object with keyed properties.
	pub const Object: Self = Self(crate::spa::sys::SPA_TYPE_Object);
	/// Timed sequence of controls.
	pub const Sequence: Self = Self(crate::spa::sys::SPA_TYPE_Sequence);
	/// Typed native pointer.
	pub const Pointer: Self = Self(crate::spa::sys::SPA_TYPE_Pointer);
	/// File descriptor represented in 64 bits.
	pub const Fd: Self = Self(crate::spa::sys::SPA_TYPE_Fd);
	/// Default value and allowed alternatives or range.
	pub const Choice: Self = Self(crate::spa::sys::SPA_TYPE_Choice);
	/// Nested POD frame.
	pub const Pod: Self = Self(crate::spa::sys::SPA_TYPE_Pod);

	/* Pointers */
	/// Pointer to an SPA buffer.
	pub const PointerBuffer: Self = Self(crate::spa::sys::SPA_TYPE_POINTER_Buffer);
	/// Pointer to an SPA metadata record.
	pub const PointerMeta: Self = Self(crate::spa::sys::SPA_TYPE_POINTER_Meta);
	/// Pointer to an SPA dictionary.
	pub const PointerDict: Self = Self(crate::spa::sys::SPA_TYPE_POINTER_Dict);

	/* Events */
	/// Device event.
	pub const EventDevice: Self = Self(crate::spa::sys::SPA_TYPE_EVENT_Device);
	/// Node event.
	pub const EventNode: Self = Self(crate::spa::sys::SPA_TYPE_EVENT_Node);

	/* Commands */
	/// Device command.
	pub const CommandDevice: Self = Self(crate::spa::sys::SPA_TYPE_COMMAND_Device);
	/// Node command.
	pub const CommandNode: Self = Self(crate::spa::sys::SPA_TYPE_COMMAND_Node);

	/* Objects */
	/// Description of an available property.
	pub const ObjectParamPropInfo: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_PropInfo);
	/// Property values.
	pub const ObjectParamProps: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_Props);
	/// Media format and its constraints.
	pub const ObjectParamFormat: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_Format);
	/// Buffer allocation requirements.
	pub const ObjectParamBuffers: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamBuffers);
	/// Buffer metadata requirements.
	pub const ObjectParamMeta: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamMeta);
	/// Shared I/O area requirements.
	pub const ObjectParamIO: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamIO);
	/// Device profile.
	pub const ObjectParamProfile: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamProfile);
	/// Port configuration.
	pub const ObjectParamPortConfig: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamPortConfig);
	/// Device routing parameters.
	pub const ObjectParamRoute: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamRoute);
	/// Graph profiling measurements.
	pub const ObjectProfiler: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_Profiler);
	/// Port latency range.
	pub const ObjectParamLatency: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamLatency);
	/// Processing latency added by a node.
	pub const ObjectParamProcessLatency: Self = Self(crate::spa::sys::SPA_TYPE_OBJECT_ParamProcessLatency);

	/* vendor extensions */
	/// Start of the PipeWire vendor type range.
	pub const VendorPipeWire: Self = Self(crate::spa::sys::SPA_TYPE_VENDOR_PipeWire);

	/// Start of the other vendor type range.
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

/// Low-level listener hook management.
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
