use std::{
	convert::TryFrom,
	fmt::{self, Debug, Display, Formatter},
};

use super::*;

/// This endpoint's media role on a connection using shared HaiCrypt keys.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MediaDirection {
	Send,
	#[default]
	Receive,
}

// https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-6
// https://github.com/Haivision/srt/blob/master/docs/features/encryption.md
#[derive(Clone, Default, Debug, Eq, PartialEq)]
pub struct Encryption {
	/// Local media direction when a passphrase is set.
	pub direction: MediaDirection,
	/// AES key size the caller generates. The default is AES-128. The listener uses
	/// the key size in the caller's key material.
	pub key_size: KeySize,
	/// Shared passphrase (10–79 bytes), or `None` to disable encryption.
	pub passphrase: Option<Passphrase>,

	pub km_refresh: KeyMaterialRefresh,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyMaterialRefresh {
	/// SRTO_KMREFRESHRATE
	/// KM Refresh Period specifies the number of packets to be sent
	/// before switching to the new SEK
	///
	/// The recommended KM Refresh Period is after 2^25 packets encrypted
	/// with the same SEK are sent.
	///
	/// The number of packets to be transmitted after which the Stream Encryption Key (SEK), used to
	/// encrypt packets, will be switched to the new one. Note that the old and new keys live in
	/// parallel for a certain period of time (see SRTO_KMPREANNOUNCE) before and after the
	/// switchover.
	///
	/// Having a preannounce period before switchover ensures the new SEK is installed at the
	/// receiver before the first packet encrypted with the new SEK is received. The old key remains
	/// active after switchover in order to decrypt packets that might still be in flight, or
	/// packets that have to be retransmitted.
	///
	/// Default value: 0 - corresponds to 16777216 packets (2^24 or 0x1000000).
	pub period: PacketCount,

	/// SRTO_KMPREANNOUNCE
	/// KM Pre-Announcement Period specifies when a new key is announced
	/// in a number of packets before key switchover.  The same value is
	/// used to determine when to decommission the old key after
	/// switchover.
	///
	/// The recommended KM Pre-Announcement Period is 4000 packets (i.e.
	/// a new key is generated, wrapped, and sent at 2^25 minus 4000
	/// packets; the old key is decommissioned at 2^25 plus 4000
	/// packets).
	///
	/// The interval (defined in packets) between when a new Stream Encrypting Key (SEK) is sent and
	/// when switchover occurs. This value also applies to the subsequent interval between when
	/// switchover occurs and when the old SEK is decommissioned.
	///
	/// At SRTO_KMPREANNOUNCE packets before switchover the new key is sent (repeatedly, if
	/// necessary, until it is confirmed by the receiver).
	///
	/// At the switchover point (see SRTO_KMREFRESHRATE), the sender starts encrypting and sending
	/// packets using the new key. The old key persists in case it is needed to decrypt packets that
	/// were in the flight window, or retransmitted packets.
	///
	/// The old key is decommissioned at SRTO_KMPREANNOUNCE packets after switchover.
	///
	/// The allowed range for this value is between 1 and half of the current value of
	/// SRTO_KMREFRESHRATE. The minimum value should never be less than the flight window SRTO_FC
	/// (i.e. the number of packets that have already left the sender but have not yet arrived at
	/// the receiver).
	///
	/// The value of SRTO_KMPREANNOUNCE must not exceed (SRTO_KMREFRESHRATE - 1) / 2`.
	///
	/// Default value: 2^12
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
#[derive(Copy, Clone, Debug, Eq, PartialEq, Default)]
pub enum KeySize {
	#[default]
	Unspecified,
	AES128,
	AES192,
	AES256,
}

impl KeySize {
	pub fn as_raw(self) -> u8 {
		use KeySize::*;
		match self {
			Unspecified => 0,
			AES128 => 16,
			AES192 => 24,
			AES256 => 32,
		}
	}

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
