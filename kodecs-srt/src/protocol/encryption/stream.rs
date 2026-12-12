//! The even and odd stream encryption keys, wrapped into and out of key material.

use std::fmt::Debug;

use cipher::{KeyIvInit, StreamCipher};

use crate::{
	options::{KeySize, Passphrase},
	packet::*,
};

use super::key::*;

type Aes128Ctr = ctr::Ctr64BE<aes::Aes128>;
type Aes192Ctr = ctr::Ctr64BE<aes::Aes192>;
type Aes256Ctr = ctr::Ctr64BE<aes::Aes256>;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum KeyMaterialError {
	/// The connection is not encrypted.
	NoKeys,
	/// A cipher other than AES-CTR, the one this crate implements.
	UnsupportedCipher(CipherType),
	/// The salt or a key has the wrong length.
	Malformed,
	/// The keys fail the wrap's integrity check: a different passphrase.
	BadSecret,
	/// A key refresh with a different salt or key size, which would need the passphrase key
	/// derived again. libsrt keeps both for the connection's life.
	Rekeyed,
	/// A key refresh response that does not echo the request.
	InvalidRefreshResponse(KeyingMaterialMessage),
}

/// The stream keys, and the passphrase key that wraps them, derived once per connection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StreamEncryptionKeys {
	salt: Salt,
	kek: KeyEncryptionKey,
	even_key: Option<EncryptionKey>,
	odd_key: Option<EncryptionKey>,
	/// The keys a refresh replaced in each slot, which a late copy of an older refresh can't
	/// put back.
	replaced_even: Option<EncryptionKey>,
	replaced_odd: Option<EncryptionKey>,
}

impl StreamEncryptionKeys {
	pub(crate) fn new_random(passphrase: &Passphrase, key_size: KeySize) -> Self {
		let salt = Salt::new_random();
		Self {
			kek: KeyEncryptionKey::new(passphrase, key_size, &salt),
			salt,
			even_key: Some(EncryptionKey::new_random(key_size)),
			odd_key: Some(EncryptionKey::new_random(key_size)),
			replaced_even: None,
			replaced_odd: None,
		}
	}

	pub(super) fn initial_key(&self) -> DataEncryption {
		if self.even_key.is_some() {
			DataEncryption::Even
		} else {
			DataEncryption::Odd
		}
	}

	/// The size of the keys.
	pub(crate) fn key_size(&self) -> KeySize {
		self.even_key
			.as_ref()
			.or(self.odd_key.as_ref())
			.map_or(KeySize::Unspecified, EncryptionKey::size)
	}

	/// Replaces the key `active_sek` isn't using with a new one, returning the key material
	/// that announces it.
	pub(crate) fn commission_next_key(&mut self, active_sek: DataEncryption) -> Option<KeyingMaterialMessage> {
		use DataEncryption::*;
		let key = EncryptionKey::new_random(self.key_size());
		match active_sek {
			Even => self.odd_key = Some(key),
			Odd => self.even_key = Some(key),
			None => return Option::None,
		}
		self.wrap()
	}

	/// Unwraps the keys in `key_material`, at whatever size they have.
	pub(crate) fn unwrap_from(
		passphrase: &Passphrase,
		key_material: &KeyingMaterialMessage,
	) -> Result<Self, KeyMaterialError> {
		let (salt, key_size) = Self::check(key_material)?;
		let kek = KeyEncryptionKey::new(passphrase, key_size, &salt);
		let (even_key, odd_key) = Self::unwrap_keys(&kek, key_material)?;
		Ok(StreamEncryptionKeys {
			salt,
			kek,
			even_key,
			odd_key,
			replaced_even: None,
			replaced_odd: None,
		})
	}

	/// Takes the keys a key refresh carries, under the passphrase key the connection already
	/// has, so a refresh costs an unwrap rather than a key derivation.
	pub(crate) fn refresh(&mut self, key_material: &KeyingMaterialMessage) -> Result<(), KeyMaterialError> {
		let (salt, key_size) = Self::check(key_material)?;
		if salt != self.salt || key_size != self.key_size() {
			return Err(KeyMaterialError::Rekeyed);
		}
		let (even, odd) = Self::unwrap_keys(&self.kek, key_material)?;
		Self::install(&mut self.even_key, &mut self.replaced_even, even);
		Self::install(&mut self.odd_key, &mut self.replaced_odd, odd);
		Ok(())
	}

	/// Put a refreshed `key` in `slot`, unless it is the key a refresh already replaced there,
	/// which only a late copy of an older refresh carries.
	fn install(slot: &mut Option<EncryptionKey>, replaced: &mut Option<EncryptionKey>, key: Option<EncryptionKey>) {
		let Some(key) = key else { return };
		if slot.as_ref() != Some(&key) && replaced.as_ref() != Some(&key) {
			*replaced = slot.replace(key);
		}
	}

	/// The salt and key size of key material that agrees with itself.
	fn check(key_material: &KeyingMaterialMessage) -> Result<(Salt, KeySize), KeyMaterialError> {
		use KeyMaterialError::*;

		if key_material.cipher != CipherType::Ctr {
			return Err(UnsupportedCipher(key_material.cipher));
		}

		let salt = Salt::try_from(&key_material.salt).ok_or(Malformed)?;
		let key_len = key_material.key_len();
		let key_size = u16::try_from(key_len)
			.ok()
			.and_then(|len| KeySize::try_from(len).ok())
			.ok_or(Malformed)?;
		if !(KeyFlags::EVEN | KeyFlags::ODD).contains(key_material.key_flags) {
			return Err(Malformed);
		}
		let count = key_material.key_flags.bits().count_ones() as usize;
		if key_size == KeySize::Unspecified || count == 0 || key_material.wrapped_keys.len() != key_len * count + 8 {
			return Err(Malformed);
		}
		Ok((salt, key_size))
	}

	fn unwrap_keys(
		kek: &KeyEncryptionKey,
		key_material: &KeyingMaterialMessage,
	) -> Result<(Option<EncryptionKey>, Option<EncryptionKey>), KeyMaterialError> {
		use KeyMaterialError::*;
		let key_len = key_material.key_len();
		let keys = kek.unwrap(&key_material.wrapped_keys).ok_or(BadSecret)?;

		// The even key comes first when both are present.
		let mut keys = keys.chunks_exact(key_len).map(EncryptionKey::try_from);
		let even_key = match key_material.key_flags.contains(KeyFlags::EVEN) {
			true => Some(keys.next().flatten().ok_or(Malformed)?),
			false => None,
		};
		let odd_key = match key_material.key_flags.contains(KeyFlags::ODD) {
			true => Some(keys.next().flatten().ok_or(Malformed)?),
			false => None,
		};

		Ok((even_key, odd_key))
	}

	/// Wraps the keys under the passphrase key, or `None` without any.
	pub(crate) fn wrap(&self) -> Option<KeyingMaterialMessage> {
		let key_flags = match (&self.even_key, &self.odd_key) {
			(Some(_), Some(_)) => KeyFlags::EVEN | KeyFlags::ODD,
			(Some(_), None) => KeyFlags::EVEN,
			(None, Some(_)) => KeyFlags::ODD,
			(None, None) => return None,
		};

		let mut keys = Vec::new();
		if let Some(k) = &self.even_key {
			keys.extend(k.as_bytes());
		}
		if let Some(k) = &self.odd_key {
			keys.extend(k.as_bytes());
		}

		Some(KeyingMaterialMessage {
			pt: PacketType::KeyingMaterial,
			key_flags,
			keki: 0,
			cipher: CipherType::Ctr,
			auth: Auth::None,
			salt: self.salt.as_slice().to_vec(),
			wrapped_keys: self.kek.wrap(&keys)?,
		})
	}

	/// Encrypts or decrypts `data` in place with the selected key, returning its length, or
	/// `None` without that key.
	pub(crate) fn apply(&self, sek_selection: DataEncryption, seq_number: SeqNumber, data: &mut [u8]) -> Option<usize> {
		let sek = self.get_key(sek_selection)?;
		let iv = self.salt.generate_stream_iv_for(seq_number);
		let iv = iv.as_bytes().into();

		use EncryptionKey::*;
		match sek {
			Bytes16(key) => Aes128Ctr::new(key.into(), iv).apply_keystream(data),
			Bytes24(key) => Aes192Ctr::new(key.into(), iv).apply_keystream(data),
			Bytes32(key) => Aes256Ctr::new(key.into(), iv).apply_keystream(data),
		};

		Some(data.len())
	}

	fn get_key(&self, active: DataEncryption) -> Option<&EncryptionKey> {
		use crate::packet::DataEncryption::*;
		match active {
			Even => self.even_key.as_ref(),
			Odd => self.odd_key.as_ref(),
			None => Option::None,
		}
	}
}

#[cfg(test)]
mod test {
	use super::*;
	use assert_matches::assert_matches;

	fn passphrase(text: &str) -> Passphrase {
		Passphrase::try_from(text.to_string()).unwrap()
	}

	fn key(bytes: &[u8]) -> Option<EncryptionKey> {
		EncryptionKey::try_from(bytes)
	}

	#[test]
	fn wrap_keys() {
		let salt = b"\x00\x00\x00\x00\x00\x00\x00\x00\x85\x2c\x3c\xcd\x02\x65\x1a\x22";
		let salt_ = Salt::try_from(salt).unwrap();
		let stream_encryption = StreamEncryptionKeys {
			kek: KeyEncryptionKey::new(&passphrase("password123"), KeySize::AES128, &salt_),
			salt: salt_,
			odd_key: None,
			even_key: key(b"\r\xab\xc8n/2\xb4\xa7\xb9\xbb\xa2\xf31*\xe4\""),
			replaced_even: None,
			replaced_odd: None,
		};

		let expected_wrapped_keys = b"31ea\x11\xe8\xb0P\xfe\x99\x9f\xd5h\xc2b\xfb\x1a3\xcc\xc8\x9cNw\xca";
		let expected_keying_material = KeyingMaterialMessage {
			pt: PacketType::KeyingMaterial,
			key_flags: KeyFlags::EVEN,
			keki: 0,
			cipher: CipherType::Ctr,
			auth: Auth::None,
			salt: salt.to_vec(),
			wrapped_keys: expected_wrapped_keys.to_vec(),
		};

		let keying_material = stream_encryption.wrap();
		assert_eq!(keying_material, Some(expected_keying_material));
	}

	#[test]
	fn bad_password() {
		let key_material = KeyingMaterialMessage {
			pt: PacketType::KeyingMaterial,
			key_flags: KeyFlags::ODD,
			keki: 0,
			cipher: CipherType::Ctr,
			auth: Auth::None,
			salt: b"\x00\x00\x00\x00\x00\x00\x00\x00\x85\x2c\x3c\xcd\x02\x65\x1a\x22"[..].into(),
			wrapped_keys: b"31ea\x11\xe8\xb0P\xfe\x99\x9f\xd5h\xc2b\xfb\x1a3\xcc\xc8\x9cNw\xca"[..].into(),
		};

		let res = StreamEncryptionKeys::unwrap_from(&passphrase("badpassword"), &key_material);

		assert_matches!(res, Err(KeyMaterialError::BadSecret));
	}

	#[test]
	fn wrap_key2() {
		let salt = b"\x00\x00\x00\x00\x00\x00\x00\x00n\xd5+\x196\nq8";

		let keying_material = KeyingMaterialMessage {
			pt: PacketType::KeyingMaterial,
			key_flags: KeyFlags::ODD,
			keki: 0,
			cipher: CipherType::Ctr,
			auth: Auth::None,
			salt: salt.to_vec(),
			wrapped_keys: b"U\x06\xe9\xfd\xdfd\xf1'nr\xf4\xe9f\x81#(\xb7\xb5D\x19{\x9b\xcdx".to_vec(),
		};

		let unwrapped = StreamEncryptionKeys::unwrap_from(&passphrase("password123"), &keying_material).unwrap();
		assert_eq!(unwrapped.key_size(), KeySize::AES128);
		assert_eq!(unwrapped.wrap(), Some(keying_material));
	}

	/// Each key size round-trips with both keys, and key material that contradicts itself is
	/// refused rather than trusted.
	#[test]
	fn unwrap_checks_the_key_material() {
		let pass = passphrase("password123");
		for size in [KeySize::AES128, KeySize::AES192, KeySize::AES256] {
			let keys = StreamEncryptionKeys::new_random(&pass, size);
			let km = keys.wrap().unwrap();
			assert_eq!(km.key_len(), size.as_usize());
			assert_eq!(StreamEncryptionKeys::unwrap_from(&pass, &km), Ok(keys));
		}

		let km = StreamEncryptionKeys::new_random(&pass, KeySize::AES128).wrap().unwrap();
		// Both keys read as one of twice the size, which then fails to unwrap.
		let one_flag = KeyingMaterialMessage {
			key_flags: KeyFlags::EVEN,
			..km.clone()
		};
		assert_eq!(
			StreamEncryptionKeys::unwrap_from(&pass, &one_flag),
			Err(KeyMaterialError::BadSecret)
		);

		let malformed = [
			KeyingMaterialMessage {
				key_flags: KeyFlags::empty(),
				..km.clone()
			},
			KeyingMaterialMessage {
				salt: vec![0; 8],
				..km.clone()
			},
			KeyingMaterialMessage {
				wrapped_keys: vec![0; 8],
				..km.clone()
			},
		];
		for km in malformed {
			assert_eq!(
				StreamEncryptionKeys::unwrap_from(&pass, &km),
				Err(KeyMaterialError::Malformed)
			);
		}

		let gcm = KeyingMaterialMessage {
			cipher: CipherType::Cbc,
			..km
		};
		assert_eq!(
			StreamEncryptionKeys::unwrap_from(&pass, &gcm),
			Err(KeyMaterialError::UnsupportedCipher(CipherType::Cbc))
		);
	}

	/// A refresh reuses the connection's passphrase key, and one that would need it derived
	/// again is refused.
	#[test]
	fn refresh_keeps_the_salt_and_size() {
		let pass = passphrase("password123");
		let mut receiver = StreamEncryptionKeys::new_random(&pass, KeySize::AES128);
		let mut sender = receiver.clone();

		let km = sender.commission_next_key(DataEncryption::Even).unwrap();
		assert_eq!(receiver.refresh(&km), Ok(()));
		assert_eq!(receiver.wrap(), sender.wrap());

		let other_salt = StreamEncryptionKeys::new_random(&pass, KeySize::AES128).wrap().unwrap();
		assert_eq!(receiver.refresh(&other_salt), Err(KeyMaterialError::Rekeyed));

		let other_size = KeyingMaterialMessage {
			salt: km.salt.clone(),
			..StreamEncryptionKeys::new_random(&pass, KeySize::AES256).wrap().unwrap()
		};
		assert_eq!(receiver.refresh(&other_size), Err(KeyMaterialError::Rekeyed));
		assert_eq!(receiver.wrap(), sender.wrap());
	}
}
