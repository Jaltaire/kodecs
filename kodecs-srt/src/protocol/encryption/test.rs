use super::*;

fn key_settings() -> KeySettings {
	KeySettings {
		direction: MediaDirection::Send,
		key_size: KeySize::AES192,
		passphrase: Passphrase::try_from("1234567890".to_string()).unwrap(),
	}
}

fn new_settings() -> CipherSettings {
	CipherSettings::new_random(&key_settings(), &Default::default(), &mut crate::rng::test_rng())
}

fn data_packet(encryption: DataEncryption, payload: &str) -> DataPacket {
	DataPacket {
		seq_number: SeqNumber::new_truncate(3),
		message_loc: PacketLocation::ONLY,
		in_order_delivery: false,
		encryption,
		retransmitted: false,
		message_number: MsgNumber::new_truncate(1),
		timestamp: TimeStamp::MIN,
		dest_sockid: SocketId(0),
		payload: bytes::Bytes::copy_from_slice(payload.as_bytes()),
	}
}

fn decrypt(decryption: &Decryption, packet: &DataPacket) -> Result<DataPacket, DecryptionError> {
	let mut packet = packet.clone();
	decryption.decrypt(&mut packet)?;
	Ok(packet)
}

#[test]
fn round_trip() {
	let settings = new_settings();
	let original_packet = data_packet(DataEncryption::None, "test round_trip");

	let decryption = Decryption::new(Some(settings.peer(&key_settings())));
	let mut encryption = Encryption::new(Some(settings));
	let mut encrypted_packet = original_packet.clone();
	let key_material = encryption
		.encrypt(&mut encrypted_packet, 0, DataEncryption::None)
		.unwrap();
	assert_ne!(encrypted_packet, original_packet);
	assert_eq!(key_material, None);

	let mut decrypted_packet = encrypted_packet;
	assert_eq!(
		decryption.decrypt(&mut decrypted_packet),
		Ok(original_packet.payload.len())
	);
	assert_eq!(decrypted_packet, original_packet);
}

#[test]
fn decryption_failure() {
	use DecryptionError::*;
	let with_keys = || Decryption::new(Some(new_settings()));
	let without_keys = || Decryption::new(None);
	let new_packet = |encryption| data_packet(encryption, "test decryption_failure");

	let packet = new_packet(DataEncryption::None);
	assert_eq!(decrypt(&with_keys(), &packet), Err(UnexpectedUnencryptedPacket));
	assert_eq!(decrypt(&without_keys(), &packet), Ok(packet));

	for sek in [DataEncryption::Even, DataEncryption::Odd] {
		let packet = new_packet(sek);
		assert_eq!(decrypt(&without_keys(), &packet), Err(UnexpectedEncryptedPacket));
	}
}

#[test]
fn a_key_covers_less_than_one_sequence_space_including_unsent_packets() {
	let mut sender = Encryption::new(Some(new_settings()));
	let packet = data_packet(DataEncryption::None, "payload");
	let mut first = packet.clone();
	sender.encrypt(&mut first, 0, DataEncryption::None).unwrap();
	let mut last = packet.clone();
	last.seq_number = packet.seq_number - 1;
	sender
		.encrypt(&mut last, u64::from(SeqNumber::MAX) - 1, DataEncryption::Even)
		.unwrap();
	let mut repeated = packet.clone();
	assert_eq!(
		sender.encrypt(&mut repeated, u64::from(SeqNumber::MAX), DataEncryption::Even),
		Err(KeyExpired)
	);
	assert_eq!(repeated, packet);
}

/// A payload nothing else shares is transformed where it lies; a shared one is copied, leaving
/// the other holder's bytes alone.
#[test]
fn payloads_are_encrypted_in_place_when_unshared() {
	let settings = new_settings();
	let decryption = Decryption::new(Some(settings.peer(&key_settings())));
	let mut encryption = Encryption::new(Some(settings));

	let mut packet = data_packet(DataEncryption::None, "unshared payload");
	packet.payload = bytes::Bytes::from(b"unshared payload".to_vec());
	let address = packet.payload.as_ptr();
	encryption.encrypt(&mut packet, 0, DataEncryption::None).unwrap();
	assert_eq!(packet.payload.as_ptr(), address);
	decryption.decrypt(&mut packet).unwrap();
	assert_eq!(packet.payload.as_ptr(), address);
	assert_eq!(&packet.payload[..], b"unshared payload");

	let shared = bytes::Bytes::from(b"shared payload".to_vec());
	let mut packet = data_packet(DataEncryption::None, "");
	packet.payload = shared.clone();
	encryption.encrypt(&mut packet, 1, DataEncryption::None).unwrap();
	assert_eq!(&shared[..], b"shared payload");
	assert_ne!(packet.payload, shared);
}
