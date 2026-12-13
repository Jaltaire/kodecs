//! HaiCrypt, SRT's AES-CTR payload encryption, and the key refreshes that rotate its keys.

pub(crate) mod key;
pub(crate) mod stream;

use std::fmt::Debug;

use bytes::{Bytes, BytesMut};

use crate::{packet::*, settings::*};

use stream::KeyMaterialError;
#[cfg(test)]
use stream::StreamEncryptionKeys;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DecryptionError {
	/// A plaintext packet on an encrypted connection.
	UnexpectedUnencryptedPacket,
	/// An encrypted packet on a plaintext connection.
	UnexpectedEncryptedPacket,
	/// An encrypted packet under a key the peer never sent.
	DecryptionFailure,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Decryption {
	cipher: Option<CipherSettings>,
}

impl Decryption {
	pub(crate) fn new(cipher: Option<CipherSettings>) -> Self {
		Self { cipher }
	}

	/// Decrypts `packet` in place, returning the bytes it decrypted.
	pub(crate) fn decrypt(&self, packet: &mut DataPacket) -> Result<usize, DecryptionError> {
		use DecryptionError::*;
		match (packet.encryption, &self.cipher) {
			(DataEncryption::None, None) => Ok(0),
			(DataEncryption::None, Some(_)) => Err(UnexpectedUnencryptedPacket),
			(DataEncryption::Even | DataEncryption::Odd, None) => Err(UnexpectedEncryptedPacket),
			(selected_sek, Some(cipher)) => {
				if !cipher.stream_keys.has_key(selected_sek) {
					return Err(DecryptionFailure);
				}
				let bytes = apply_in_place(&mut packet.payload, |data| {
					cipher.stream_keys.apply(selected_sek, packet.seq_number, data)
				})
				.ok_or(DecryptionFailure)?;
				packet.encryption = DataEncryption::None;
				Ok(bytes)
			}
		}
	}

	#[cfg(test)]
	pub(crate) fn stream_keys(&self) -> Option<&StreamEncryptionKeys> {
		self.cipher.as_ref().map(|cipher| &cipher.stream_keys)
	}

	/// Takes the keys a peer's key refresh request carries, returning the response that
	/// acknowledges them.
	pub(crate) fn refresh_key_material(
		&mut self,
		keying_material: KeyingMaterialMessage,
	) -> Result<KeyingMaterialMessage, KeyMaterialError> {
		let cipher = self.cipher.as_mut().ok_or(KeyMaterialError::NoKeys)?;
		cipher.stream_keys.refresh(&keying_material)?;
		Ok(keying_material)
	}
}

/// Runs `apply` over a payload's bytes in place when nothing else shares them, or over a copy.
fn apply_in_place(payload: &mut Bytes, apply: impl FnOnce(&mut [u8]) -> Option<usize>) -> Option<usize> {
	let mut data = std::mem::take(payload)
		.try_into_mut()
		.unwrap_or_else(|shared| BytesMut::from(&shared[..]));
	let applied = apply(&mut data);
	*payload = data.freeze();
	applied
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Encryption(Option<EncryptionState>);

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct EncryptionState {
	cipher: CipherSettings,
	active_sek: DataEncryption,
	first_ordinal: Option<u64>,
	sent: usize,
	rotation: Rotation,
	until_retry: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum Rotation {
	Idle,
	Announced(KeyingMaterialMessage),
	Acknowledged,
}

/// Sending would reuse an AES-CTR packet IV.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct KeyExpired;

impl Encryption {
	pub(crate) fn new(settings: Option<CipherSettings>) -> Self {
		Self(settings.map(|cipher| EncryptionState {
			active_sek: cipher.stream_keys.initial_key(),
			cipher,
			first_ordinal: None,
			sent: 0,
			rotation: Rotation::Idle,
			until_retry: 0,
		}))
	}

	/// Encrypts a packet on its first send. The ordinal includes sequences skipped before transmission.
	pub(crate) fn encrypt(
		&mut self,
		packet: &mut DataPacket,
		ordinal: u64,
		oldest: DataEncryption,
	) -> Result<Option<KeyingMaterialMessage>, KeyExpired> {
		let Some(state) = &mut self.0 else { return Ok(None) };
		let refresh = &state.cipher.key_refresh;
		if state.sent >= refresh.period() && matches!(state.rotation, Rotation::Acknowledged) {
			state.active_sek = match state.active_sek {
				DataEncryption::Even => DataEncryption::Odd,
				DataEncryption::Odd => DataEncryption::Even,
				DataEncryption::None => unreachable!("active key is installed"),
			};
			state.rotation = Rotation::Idle;
			state.first_ordinal = None;
			state.sent = 0;
		}
		if ordinal - *state.first_ordinal.get_or_insert(ordinal) >= u64::from(SeqNumber::MAX) {
			return Err(KeyExpired);
		}

		// Sent packets are contiguous in key order. If a previous generation is
		// still retransmittable it owns the oldest packet in the window.
		if state.sent >= refresh.period() - refresh.pre_announcement_period()
			&& matches!(state.rotation, Rotation::Idle)
			&& (oldest == DataEncryption::None || oldest == state.active_sek)
		{
			let km = state
				.cipher
				.stream_keys
				.commission_next_key(state.active_sek, &mut state.cipher.rng)
				.expect("active key is installed");
			state.rotation = Rotation::Announced(km);
			state.until_retry = 0;
		}
		let keys = &state.cipher.stream_keys;
		apply_in_place(&mut packet.payload, |data| {
			keys.apply(state.active_sek, packet.seq_number, data)
		})
		.expect("active key is installed");
		packet.encryption = state.active_sek;
		state.sent += 1;

		let refresh = &state.cipher.key_refresh;
		if let Rotation::Announced(km) = &state.rotation {
			if state.until_retry == 0 {
				state.until_retry = refresh.pre_announcement_period().min(1_000);
				return Ok(Some(km.clone()));
			}
			state.until_retry -= 1;
		}
		Ok(None)
	}

	#[cfg(test)]
	pub(crate) fn stream_keys(&self) -> Option<&StreamEncryptionKeys> {
		self.0.as_ref().map(|state| &state.cipher.stream_keys)
	}

	/// Stops announcing key material once the peer echoes it back.
	pub(crate) fn handle_key_refresh_response(&mut self, km: KeyingMaterialMessage) -> Result<(), KeyMaterialError> {
		let state = self.0.as_mut().ok_or(KeyMaterialError::NoKeys)?;
		if matches!(&state.rotation, Rotation::Announced(expected) if *expected == km) {
			state.rotation = Rotation::Acknowledged;
			Ok(())
		} else {
			Err(KeyMaterialError::InvalidRefreshResponse(km))
		}
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
