// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

use crate::spa::param::audio::AudioFormat;
use crate::spa::pod::{Property, Value, ValueArray};
use crate::spa::utils::{
	self,
	result::{Error, SpaSuccess},
};

bitflags::bitflags! {
	/// Channel positioning flags for raw audio.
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
	/// Start with no format, rate or channels and unspecified channel positions.
	pub fn new() -> Self {
		Self(crate::spa::sys::spa_audio_info_raw {
			format: AudioFormat::Unknown.as_raw(),
			flags: AudioInfoRawFlags::UNPOSITIONED.bits(),
			rate: 0,
			channels: 0,
			position: [0; crate::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize],
		})
	}

	/// Set the sample format and layout.
	pub fn set_format(&mut self, format: AudioFormat) {
		self.0.format = format.as_raw();
	}

	/// Sample format and layout.
	pub fn format(&self) -> AudioFormat {
		AudioFormat::from_raw(self.0.format)
	}

	/// Set the channel positioning flags.
	pub fn set_flags(&mut self, flags: AudioInfoRawFlags) {
		self.0.flags = flags.bits();
	}

	/// Channel positioning flags.
	pub fn flags(&self) -> AudioInfoRawFlags {
		AudioInfoRawFlags::from_bits_retain(self.0.flags)
	}

	/// Set the sample rate in Hz.
	pub fn set_rate(&mut self, rate: u32) {
		self.0.rate = rate;
	}

	/// Sample rate in Hz.
	pub fn rate(&self) -> u32 {
		self.0.rate
	}

	/// Set the channel count without changing the position array.
	///
	/// # Panics
	/// Panics above [`MAX_CHANNELS`](super::MAX_CHANNELS).
	pub fn set_channels(&mut self, channels: u32) {
		assert!(channels as usize <= self.0.position.len());
		self.0.channels = channels;
	}

	/// Number of samples in one audio frame, one per channel.
	pub fn channels(&self) -> u32 {
		self.0.channels
	}

	/// Replace the SPA channel IDs in sample order. A zero first ID sets `UNPOSITIONED`, otherwise it is cleared.
	pub fn set_position(&mut self, position: [u32; crate::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize]) {
		self.0.position = position;
		if position[0] == 0 {
			self.0.flags |= AudioInfoRawFlags::UNPOSITIONED.bits();
		} else {
			self.0.flags &= AudioInfoRawFlags::UNPOSITIONED.complement().bits();
		};
	}

	/// SPA channel IDs in sample order. Only the first [`channels`](Self::channels) entries apply.
	pub fn position(&self) -> [u32; crate::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize] {
		self.0.position
	}

	/// Apply negotiated audio properties, retaining omitted format, rate and channel count.
	/// Clears all flags if there is one position ID per channel. Otherwise resets the
	/// positions and replaces all flags with `UNPOSITIONED`.
	///
	/// Returns `EINVAL` without modifying `self` for a non-format object, invalid framing,
	/// a malformed audio property, negative rates or channel counts, or more than
	/// [`MAX_CHANNELS`](super::MAX_CHANNELS) channels. Properties of an unexpected type are ignored.
	pub fn parse(&mut self, format: &crate::spa::pod::Pod) -> Result<SpaSuccess, Error> {
		crate::spa::param::format_utils::audio(format, self)
	}

	/// Obtain an [`AudioInfoRaw`] from a raw `spa_audio_info_raw` variant.
	///
	/// # Panics
	/// Panics if the channel count exceeds the position array length.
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
