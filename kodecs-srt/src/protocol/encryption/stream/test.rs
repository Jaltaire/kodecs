use super::*;
use crate::rng::test_rng;
use assert_matches::assert_matches;

fn passphrase(text: &str) -> Passphrase {
	Passphrase::try_from(text.to_string()).unwrap()
}

fn key(bytes: &[u8]) -> Option<StreamKey> {
	EncryptionKey::try_from(bytes).map(StreamKey::new)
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
		retired: VecDeque::new(),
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
		let keys = StreamEncryptionKeys::new_random(&pass, size, &mut test_rng());
		let km = keys.wrap().unwrap();
		assert_eq!(km.key_len(), size.as_usize());
		assert_eq!(StreamEncryptionKeys::unwrap_from(&pass, &km), Ok(keys));
	}

	let km = StreamEncryptionKeys::new_random(&pass, KeySize::AES128, &mut test_rng())
		.wrap()
		.unwrap();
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
	let mut receiver = StreamEncryptionKeys::new_random(&pass, KeySize::AES128, &mut test_rng());
	let mut sender = receiver.peer(&pass);

	let km = sender
		.commission_next_key(DataEncryption::Even, &mut test_rng())
		.unwrap();
	assert_eq!(receiver.refresh(&km), Ok(()));
	assert_eq!(receiver.wrap(), sender.wrap());

	let other_salt = StreamEncryptionKeys::new_random(&pass, KeySize::AES128, &mut test_rng())
		.wrap()
		.unwrap();
	assert_eq!(receiver.refresh(&other_salt), Err(KeyMaterialError::Rekeyed));

	let other_size = KeyingMaterialMessage {
		salt: km.salt.clone(),
		..StreamEncryptionKeys::new_random(&pass, KeySize::AES256, &mut test_rng())
			.wrap()
			.unwrap()
	};
	assert_eq!(receiver.refresh(&other_size), Err(KeyMaterialError::Rekeyed));
	assert_eq!(receiver.wrap(), sender.wrap());
}

/// Only the refresh after the last one installs keys. Late copies of older refreshes, one or
/// two rotations back, are answered but never put a retired key back in either slot.
#[test]
fn refreshes_advance_one_rotation_at_a_time() {
	let pass = passphrase("password123");
	let mut sender = StreamEncryptionKeys::new_random(&pass, KeySize::AES128, &mut test_rng());
	let mut receiver = sender.peer(&pass);
	let mut active = DataEncryption::Even;
	let mut announced = Vec::new();
	for _ in 0..4 {
		let km = sender.commission_next_key(active, &mut test_rng()).unwrap();
		assert_eq!(receiver.refresh(&km), Ok(()));
		assert_eq!(receiver.wrap(), sender.wrap());
		announced.push(km);
		active = match active {
			DataEncryption::Even => DataEncryption::Odd,
			_ => DataEncryption::Even,
		};
		for old in &announced {
			assert_eq!(receiver.refresh(old), Ok(()), "a late copy is still answered");
			assert_eq!(receiver.wrap(), sender.wrap(), "and changes nothing");
		}
	}

	// Key material carrying only the key in use, as libsrt sends after switching, changes
	// nothing either.
	let current = KeyingMaterialMessage {
		key_flags: KeyFlags::EVEN,
		..StreamEncryptionKeys {
			odd_key: None,
			..sender.peer(&pass)
		}
		.wrap()
		.unwrap()
	};
	assert_eq!(receiver.refresh(&current), Ok(()));
	assert_eq!(receiver.wrap(), sender.wrap());
}

/// A receiver that missed libsrt's pre-announcement of the next key still installs it from the
/// key material libsrt sends with that key alone once it switches, and a replay of the missed
/// pre-announcement after a later rotation can't put the replaced key back.
#[test]
fn a_missed_refresh_is_repaired_by_the_next_key_alone() {
	let pass = passphrase("password123");
	let mut sender = StreamEncryptionKeys::new_random(&pass, KeySize::AES128, &mut test_rng());
	let mut receiver = sender.peer(&pass);
	let alone = |keys: &StreamEncryptionKeys, slot: DataEncryption| {
		let peer = keys.peer(&pass);
		let (even_key, odd_key) = match slot {
			DataEncryption::Even => (peer.even_key, None),
			_ => (None, peer.odd_key),
		};
		StreamEncryptionKeys {
			even_key,
			odd_key,
			..keys.peer(&pass)
		}
		.wrap()
		.unwrap()
	};

	let missed = sender
		.commission_next_key(DataEncryption::Even, &mut test_rng())
		.unwrap();
	assert_ne!(receiver.wrap(), sender.wrap(), "the pre-announcement was lost");
	assert_eq!(receiver.refresh(&alone(&sender, DataEncryption::Odd)), Ok(()));
	assert_eq!(receiver.wrap(), sender.wrap(), "the switched-to key installed");

	let next = sender
		.commission_next_key(DataEncryption::Odd, &mut test_rng())
		.unwrap();
	assert_eq!(receiver.refresh(&next), Ok(()));
	assert_eq!(receiver.wrap(), sender.wrap());
	assert_eq!(receiver.refresh(&missed), Ok(()), "a replay is still answered");
	assert_eq!(receiver.wrap(), sender.wrap(), "but puts back no replaced key");
}

/// A refresh zeroizes the key it replaces: the replay check remembers only a digest, which
/// holds none of the key's bytes, and still refuses that key coming back.
#[test]
fn a_replaced_key_is_remembered_only_by_its_digest() {
	let pass = passphrase("password123");
	let mut sender = StreamEncryptionKeys::new_random(&pass, KeySize::AES128, &mut test_rng());
	let mut receiver = sender.peer(&pass);
	let first = receiver.wrap().unwrap();
	let replaced = receiver.odd_key.as_ref().unwrap().key().clone();

	let km = sender
		.commission_next_key(DataEncryption::Even, &mut test_rng())
		.unwrap();
	assert_eq!(receiver.refresh(&km), Ok(()));
	assert_eq!(receiver.retired.len(), 1);
	for retired in &receiver.retired {
		let retained = retired.as_ref();
		assert!(
			!retained
				.windows(4)
				.any(|w| replaced.as_bytes().windows(4).any(|k| k == w)),
			"the retired record holds part of the replaced key"
		);
	}
	assert_eq!(receiver.refresh(&first), Ok(()));
	assert_eq!(receiver.wrap(), sender.wrap(), "the replaced key stays out");
}
