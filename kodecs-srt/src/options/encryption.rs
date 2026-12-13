use std::{
	convert::TryFrom,
	fmt::{self, Debug, Display, Formatter},
};

use super::*;

/// This endpoint's media role on a connection using shared HaiCrypt keys.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MediaDirection {
	/// Encrypt outgoing media only.
	Send,
	/// Decrypt incoming media only.
	#[default]
	Receive,
}

// https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-6
// https://github.com/Haivision/srt/blob/master/docs/features/encryption.md
/// Optional passphrase encryption for one media direction.
#[derive(Clone, Default, Debug, Eq, PartialEq)]
pub struct Encryption {
	/// Local media direction when a passphrase is set.
	pub direction: MediaDirection,
	/// AES key size the caller generates. The default is AES-128. The listener uses
	/// the key size in the caller's key material.
	pub key_size: KeySize,
	/// Shared passphrase (10–79 bytes), or `None` to disable encryption.
	pub passphrase: Option<Passphrase>,

	/// Packet intervals for changing and announcing stream keys.
	pub km_refresh: KeyMaterialRefresh,
}

/// Stream key rotation schedule, measured in packets.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyMaterialRefresh {
	/// Packets per stream key, below 2³¹. Defaults to 16,777,216 packets.
	pub period: PacketCount,

	/// How many packets before rotation to announce the next key. Must be positive and
	/// at most half the refresh period. Defaults to 4,096 packets.
	pub pre_announcement_period: PacketCount,
}

impl Default for KeyMaterialRefresh {
	fn default() -> Self {
		Self {
			// libsrt's SRTO_KMREFRESHRATE and SRTO_KMPREANNOUNCE defaults.
			period: PacketCount(1u64 << 24),
			pre_announcement_period: PacketCount(1u64 << 12),
		}
	}
}

impl Validation for Encryption {
	type Error = OptionsError;

	fn is_valid(&self) -> Result<(), Self::Error> {
		let period: u64 = self.km_refresh.period.into();
		let pre_announcement_period: u64 = self.km_refresh.pre_announcement_period.into();

		if period >= u64::from(crate::packet::SeqNumber::MAX)
			|| pre_announcement_period == 0
			|| pre_announcement_period > period / 2
		{
			Err(OptionsError::KeyMaterialRefresh(
				PacketCount(period),
				PacketCount(pre_announcement_period),
			))
		} else {
			Ok(())
		}
	}
}

// https://github.com/Haivision/srt/blob/master/docs/API/API-socket-options.md#srto_passphrase
/// Shared UTF-8 secret. Conversion rejects lengths outside 10–79 bytes.
#[derive(Clone, Eq, PartialEq)]
pub struct Passphrase(String);

impl TryFrom<String> for Passphrase {
	type Error = OptionsError;

	fn try_from(value: String) -> Result<Self, Self::Error> {
		if !(10..=79).contains(&value.len()) {
			return Err(OptionsError::PassphraseLength(value.len()));
		}
		Ok(Passphrase(value))
	}
}

impl Passphrase {
	/// Borrow the unredacted UTF-8 bytes of the secret.
	pub fn as_bytes(&self) -> &[u8] {
		self.0.as_bytes()
	}
}

impl Drop for Passphrase {
	fn drop(&mut self) {
		zeroize::Zeroize::zeroize(&mut self.0);
	}
}

impl Display for Passphrase {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		Debug::fmt(self, f)
	}
}

impl Debug for Passphrase {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.debug_struct("Passphrase").finish()
	}
}

// https://github.com/Haivision/srt/blob/master/docs/API/API-socket-options.md#srto_pbkeylen
/// AES key length. Conversion accepts 0, 16, 24 or 32 bytes.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Default)]
pub enum KeySize {
	/// Use the default caller key size or follow the caller as a listener.
	#[default]
	Unspecified,
	/// Use a 16-byte key.
	AES128,
	/// Use a 24-byte key.
	AES192,
	/// Use a 32-byte key.
	AES256,
}

impl KeySize {
	/// Return the configured byte count, or zero for [`Self::Unspecified`].
	pub fn as_raw(self) -> u8 {
		use KeySize::*;
		match self {
			Unspecified => 0,
			AES128 => 16,
			AES192 => 24,
			AES256 => 32,
		}
	}

	/// Return the byte count for key generation, defaulting to 16.
	pub fn as_usize(self) -> usize {
		use KeySize::*;
		match self {
			Unspecified => 16,
			AES128 => 16,
			AES192 => 24,
			AES256 => 32,
		}
	}
}

impl TryFrom<u16> for KeySize {
	type Error = OptionsError;

	fn try_from(value: u16) -> Result<Self, OptionsError> {
		use KeySize::*;
		match value {
			0 => Ok(Unspecified),
			16 => Ok(AES128),
			24 => Ok(AES192),
			32 => Ok(AES256),
			value => Err(OptionsError::InvalidKeySize(value)),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn formatting() {
		assert_eq!(
			format!("{:?}", Passphrase::try_from("1234567890".to_string()).unwrap()),
			"Passphrase"
		);
	}

	#[test]
	fn try_from() {
		use OptionsError::*;
		assert_eq!(Passphrase::try_from("123456789".to_string()), Err(PassphraseLength(9)));
		assert_eq!(
			Passphrase::try_from(String::from_utf8_lossy(&[b'X'; 80]).to_string()),
			Err(PassphraseLength(80))
		);
	}
}
