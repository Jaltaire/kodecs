// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use crate::spa::param::audio::AudioFormat;
use crate::spa::pod::{Property, Value, ValueArray};
use crate::spa::utils::{
	self,
	result::{Error, SpaSuccess},
};

bitflags::bitflags! {
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct AudioInfoRawFlags: u32 {
		/// the position array explicitly contains unpositioned channels.
		const UNPOSITIONED = 1<<0;
	}
}

/// Rust representation of [`crate::spa::sys::spa_audio_info_raw`].
#[repr(transparent)]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct AudioInfoRaw(crate::spa::sys::spa_audio_info_raw);

impl AudioInfoRaw {
	pub fn new() -> Self {
		Self(crate::spa::sys::spa_audio_info_raw {
			format: AudioFormat::Unknown.as_raw(),
			flags: AudioInfoRawFlags::UNPOSITIONED.bits(),
			rate: 0,
			channels: 0,
			position: [0; crate::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize],
		})
	}

	pub fn set_format(&mut self, format: AudioFormat) {
		self.0.format = format.as_raw();
	}

	pub fn format(&self) -> AudioFormat {
		AudioFormat::from_raw(self.0.format)
	}

	pub fn set_flags(&mut self, flags: AudioInfoRawFlags) {
		self.0.flags = flags.bits();
	}

	pub fn flags(&self) -> AudioInfoRawFlags {
		AudioInfoRawFlags::from_bits_retain(self.0.flags)
	}

	pub fn set_rate(&mut self, rate: u32) {
		self.0.rate = rate;
	}

	pub fn rate(&self) -> u32 {
		self.0.rate
	}

	pub fn set_channels(&mut self, channels: u32) {
		assert!(channels as usize <= self.0.position.len());
		self.0.channels = channels;
	}

	pub fn channels(&self) -> u32 {
		self.0.channels
	}

	pub fn set_position(&mut self, position: [u32; crate::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize]) {
		self.0.position = position;
		if position[0] == 0 {
			self.0.flags |= AudioInfoRawFlags::UNPOSITIONED.bits();
		} else {
			self.0.flags &= AudioInfoRawFlags::UNPOSITIONED.complement().bits();
		};
	}

	pub fn position(&self) -> [u32; crate::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize] {
		self.0.position
	}

	/// helper function to parse format properties type
	pub fn parse(&mut self, format: &crate::spa::pod::Pod) -> Result<SpaSuccess, Error> {
		crate::spa::param::format_utils::audio(format, self)
	}

	/// Obtain an [`AudioInfoRaw`] from a raw `spa_audio_info_raw` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_audio_info_raw) -> Self {
		assert!(raw.channels as usize <= raw.position.len());
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_audio_info_raw`] representing this `AudioInfoRaw`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_audio_info_raw {
		self.0
	}
}

impl Default for AudioInfoRaw {
	fn default() -> Self {
		Self::new()
	}
}

impl From<AudioInfoRaw> for Vec<Property> {
	fn from(value: AudioInfoRaw) -> Self {
		let mut props = Vec::with_capacity(6);
		props.push(Property::new(
			crate::spa::sys::SPA_FORMAT_mediaType,
			Value::Id(utils::Id(crate::spa::sys::SPA_MEDIA_TYPE_audio)),
		));
		props.push(Property::new(
			crate::spa::sys::SPA_FORMAT_mediaSubtype,
			Value::Id(utils::Id(crate::spa::sys::SPA_MEDIA_SUBTYPE_raw)),
		));

		if value.format() != AudioFormat::Unknown {
			props.push(Property::new(
				crate::spa::sys::SPA_FORMAT_AUDIO_format,
				Value::Id(utils::Id(value.format().as_raw())),
			));
		}

		if value.rate() != 0 {
			props.push(Property::new(
				crate::spa::sys::SPA_FORMAT_AUDIO_rate,
				Value::Int(value.rate() as i32),
			));
		}

		if value.channels() != 0 {
			props.push(Property::new(
				crate::spa::sys::SPA_FORMAT_AUDIO_channels,
				Value::Int(value.channels() as i32),
			));
			if !value.flags().contains(AudioInfoRawFlags::UNPOSITIONED) {
				// `set_channels` and `from_raw` keep `channels` within `position`.
				let array = value
					.position()
					.into_iter()
					.take(value.channels() as usize)
					.map(utils::Id)
					.collect();
				props.push(Property::new(
					crate::spa::sys::SPA_FORMAT_AUDIO_position,
					Value::ValueArray(ValueArray::Id(array)),
				));
			}
		}

		props
	}
}
