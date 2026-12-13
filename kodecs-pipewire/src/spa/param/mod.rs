// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Types for dealing with SPA parameters.

/// Audio sample layouts, rates and channel positions.
pub mod audio;
pub mod format;
pub mod format_utils;
/// Video pixel layouts, dimensions, timing and colorimetry.
pub mod video;

/// Different parameter types that can be queried
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[repr(transparent)]
pub struct ParamType(pub crate::spa::sys::spa_param_type);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl ParamType {
	/// invalid
	pub const Invalid: Self = Self(crate::spa::sys::SPA_PARAM_Invalid);
	/// property information as SPA_TYPE_OBJECT_PropInfo
	pub const PropInfo: Self = Self(crate::spa::sys::SPA_PARAM_PropInfo);
	/// properties as SPA_TYPE_OBJECT_Props
	pub const Props: Self = Self(crate::spa::sys::SPA_PARAM_Props);
	/// available formats as SPA_TYPE_OBJECT_Format
	pub const EnumFormat: Self = Self(crate::spa::sys::SPA_PARAM_EnumFormat);
	/// configured format as SPA_TYPE_OBJECT_Format
	pub const Format: Self = Self(crate::spa::sys::SPA_PARAM_Format);
	/// buffer configurations as SPA_TYPE_OBJECT_ParamBuffers
	pub const Buffers: Self = Self(crate::spa::sys::SPA_PARAM_Buffers);
	/// allowed metadata for buffers as SPA_TYPE_OBJECT_ParamMeta
	pub const Meta: Self = Self(crate::spa::sys::SPA_PARAM_Meta);
	/// configurable IO areas as SPA_TYPE_OBJECT_ParamIO
	pub const IO: Self = Self(crate::spa::sys::SPA_PARAM_IO);
	/// profile enumeration as SPA_TYPE_OBJECT_ParamProfile
	pub const EnumProfile: Self = Self(crate::spa::sys::SPA_PARAM_EnumProfile);
	/// profile configuration as SPA_TYPE_OBJECT_ParamProfile
	pub const Profile: Self = Self(crate::spa::sys::SPA_PARAM_Profile);
	/// port configuration enumeration as SPA_TYPE_OBJECT_ParamPortConfig
	pub const EnumPortConfig: Self = Self(crate::spa::sys::SPA_PARAM_EnumPortConfig);
	/// port configuration as SPA_TYPE_OBJECT_ParamPortConfig
	pub const PortConfig: Self = Self(crate::spa::sys::SPA_PARAM_PortConfig);
	/// routing enumeration as SPA_TYPE_OBJECT_ParamRoute
	pub const EnumRoute: Self = Self(crate::spa::sys::SPA_PARAM_EnumRoute);
	/// routing configuration as SPA_TYPE_OBJECT_ParamRoute
	pub const Route: Self = Self(crate::spa::sys::SPA_PARAM_Route);
	/// Control parameter, a SPA_TYPE_Sequence
	pub const Control: Self = Self(crate::spa::sys::SPA_PARAM_Control);
	/// latency reporting, a SPA_TYPE_OBJECT_ParamLatency
	pub const Latency: Self = Self(crate::spa::sys::SPA_PARAM_Latency);
	/// processing latency, a SPA_TYPE_OBJECT_ParamProcessLatency
	pub const ProcessLatency: Self = Self(crate::spa::sys::SPA_PARAM_ProcessLatency);

	/// Obtain a [`ParamType`] from a raw `spa_param_type` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_param_type) -> Self {
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_param_type`] representing this `ParamType`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_param_type {
		self.0
	}
}

bitflags::bitflags! {
	/// Access to a parameter an object advertises.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct ParamInfoFlags: u32 {
		/// The serial changes whenever the parameter does.
		const SERIAL = 1 << 0;
		/// The parameter can be enumerated.
		const READ = 1 << 1;
		/// The parameter can be set.
		const WRITE = 1 << 2;
		/// The parameter can be enumerated and set.
		const READWRITE = Self::READ.bits() | Self::WRITE.bits();
	}
}

/// A parameter an object advertises.
#[repr(transparent)]
pub struct ParamInfo(crate::spa::sys::spa_param_info);

impl ParamInfo {
	/// The parameter's type.
	pub fn id(&self) -> ParamType {
		ParamType::from_raw(self.0.id)
	}

	/// The access the object grants.
	pub fn flags(&self) -> ParamInfoFlags {
		ParamInfoFlags::from_bits_truncate(self.0.flags)
	}
}

impl std::fmt::Debug for ParamInfo {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("ParamInfo")
			.field("id", &self.id())
			.field("flags", &self.flags())
			.finish()
	}
}
