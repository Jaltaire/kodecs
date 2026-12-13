// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

mod raw;
pub use raw::*;

use std::ops::Range;

/// Maximum number of channels in the SPA position array.
pub const MAX_CHANNELS: usize = crate::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize;

/// Audio sample encoding and channel layout. Interleaved samples alternate channels
/// within each frame. Planar formats store each channel in a separate plane.
#[repr(transparent)]
#[derive(Debug, PartialEq, PartialOrd, Eq, Clone, Copy)]
pub struct AudioFormat(pub crate::spa::sys::spa_audio_format);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl AudioFormat {
	/// Unspecified audio format.
	pub const Unknown: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_UNKNOWN);
	/// Encoded audio with a codec-specific layout.
	pub const Encoded: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_ENCODED);
	/// Interleaved 8-bit signed PCM.
	pub const S8: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S8);
	/// Interleaved 8-bit unsigned PCM.
	pub const U8: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U8);
	/// Interleaved little-endian 16-bit signed PCM.
	pub const S16LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S16_LE);
	/// Interleaved big-endian 16-bit signed PCM.
	pub const S16BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S16_BE);
	/// Interleaved little-endian 16-bit unsigned PCM.
	pub const U16LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U16_LE);
	/// Interleaved big-endian 16-bit unsigned PCM.
	pub const U16BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U16_BE);
	/// Interleaved little-endian 24-bit signed PCM in 32-bit words.
	pub const S24_32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_32_LE);
	/// Interleaved big-endian 24-bit signed PCM in 32-bit words.
	pub const S24_32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_32_BE);
	/// Interleaved little-endian 24-bit unsigned PCM in 32-bit words.
	pub const U24_32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U24_32_LE);
	/// Interleaved big-endian 24-bit unsigned PCM in 32-bit words.
	pub const U24_32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U24_32_BE);
	/// Interleaved little-endian 32-bit signed PCM.
	pub const S32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S32_LE);
	/// Interleaved big-endian 32-bit signed PCM.
	pub const S32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S32_BE);
	/// Interleaved little-endian 32-bit unsigned PCM.
	pub const U32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U32_LE);
	/// Interleaved big-endian 32-bit unsigned PCM.
	pub const U32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U32_BE);
	/// Interleaved little-endian 24-bit signed PCM in three bytes per sample.
	pub const S24LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_LE);
	/// Interleaved big-endian 24-bit signed PCM in three bytes per sample.
	pub const S24BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_BE);
	/// Interleaved little-endian 24-bit unsigned PCM in three bytes per sample.
	pub const U24LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U24_LE);
	/// Interleaved big-endian 24-bit unsigned PCM in three bytes per sample.
	pub const U24BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U24_BE);
	/// Interleaved little-endian 20-bit signed PCM in three bytes per sample.
	pub const S20LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S20_LE);
	/// Interleaved big-endian 20-bit signed PCM in three bytes per sample.
	pub const S20BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S20_BE);
	/// Interleaved little-endian 20-bit unsigned PCM in three bytes per sample.
	pub const U20LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U20_LE);
	/// Interleaved big-endian 20-bit unsigned PCM in three bytes per sample.
	pub const U20BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U20_BE);
	/// Interleaved little-endian 18-bit signed PCM in three bytes per sample.
	pub const S18LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S18_LE);
	/// Interleaved big-endian 18-bit signed PCM in three bytes per sample.
	pub const S18BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S18_BE);
	/// Interleaved little-endian 18-bit unsigned PCM in three bytes per sample.
	pub const U18LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U18_LE);
	/// Interleaved big-endian 18-bit unsigned PCM in three bytes per sample.
	pub const U18BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U18_BE);
	/// Interleaved little-endian 32-bit floating-point PCM.
	pub const F32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F32_LE);
	/// Interleaved big-endian 32-bit floating-point PCM.
	pub const F32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F32_BE);
	/// Interleaved little-endian 64-bit floating-point PCM.
	pub const F64LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F64_LE);
	/// Interleaved big-endian 64-bit floating-point PCM.
	pub const F64BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F64_BE);
	/// Interleaved 8-bit μ-law audio.
	pub const ULAW: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_ULAW);
	/// Interleaved 8-bit A-law audio.
	pub const ALAW: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_ALAW);

	/// Interleaved native-endian 16-bit signed PCM.
	pub const S16: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S16_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S16_BE
	});
	/// Interleaved native-endian 16-bit unsigned PCM.
	pub const U16: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U16_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U16_BE
	});
	/// Interleaved native-endian 18-bit signed PCM in three bytes per sample.
	pub const S18: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S18_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S18_BE
	});
	/// Interleaved native-endian 18-bit unsigned PCM in three bytes per sample.
	pub const U18: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U18_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U18_BE
	});
	/// Interleaved native-endian 20-bit signed PCM in three bytes per sample.
	pub const S20: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S20_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S20_BE
	});
	/// Interleaved native-endian 20-bit unsigned PCM in three bytes per sample.
	pub const U20: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U20_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U20_BE
	});
	/// Interleaved native-endian 24-bit signed PCM in three bytes per sample.
	pub const S24: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S24_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S24_BE
	});
	/// Interleaved native-endian 24-bit unsigned PCM in three bytes per sample.
	pub const U24: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U24_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U24_BE
	});
	/// Interleaved native-endian 32-bit signed PCM.
	pub const S32: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S32_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S32_BE
	});
	/// Interleaved native-endian 32-bit unsigned PCM.
	pub const U32: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U32_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U32_BE
	});

	/// Planar 8-bit unsigned PCM.
	pub const U8P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U8P);
	/// Planar native-endian 16-bit signed PCM.
	pub const S16P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S16P);
	/// Planar native-endian 24-bit signed PCM in 32-bit words.
	pub const S24_32P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_32P);
	/// Planar native-endian 32-bit signed PCM.
	pub const S32P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S32P);
	/// Planar native-endian 24-bit signed PCM in three bytes per sample.
	pub const S24P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24P);
	/// Planar native-endian 32-bit floating-point PCM.
	pub const F32P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F32P);
	/// Planar native-endian 64-bit floating-point PCM.
	pub const F64P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F64P);
	/// Planar 8-bit signed PCM.
	pub const S8P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S8P);

	const INTERLEAVED_RANGE: Range<Self> = Self::S8..Self(crate::spa::sys::SPA_AUDIO_FORMAT_START_Planar);
	const PLANAR_RANGE: Range<Self> = Self::U8P..Self(crate::spa::sys::SPA_AUDIO_FORMAT_START_Other);

	/// Whether successive channels share a single interleaved plane.
	pub fn is_interleaved(&self) -> bool {
		Self::INTERLEAVED_RANGE.contains(self)
	}

	/// Whether each channel occupies its own plane.
	pub fn is_planar(&self) -> bool {
		Self::PLANAR_RANGE.contains(self)
	}

	/// Obtain an [`AudioFormat`] from a raw `spa_audio_format` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_audio_format) -> Self {
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_audio_format`] representing this `AudioFormat`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_audio_format {
		self.0
	}
}

pub use crate::spa::sys::spa_audio_channel as AudioChannel;
