//! HaiCrypt's keys: the salt, the stream encryption keys, and the passphrase key that wraps
//! them.

use std::{
	fmt::{self, Debug, Formatter},
	hash::{Hash, Hasher},
};

use aes::{Aes128, Aes192, Aes256};
use aes_kw::AesKw;
use cipher::{InnerIvInit, KeyInit, StreamCipher};
use sha1::{Digest, Sha1};
use zeroize::{Zeroize, Zeroizing};

use crate::{
	options::{KeySize, Passphrase},
	packet::SeqNumber,
	rng::Rng,
};

fn write_hex(f: &mut Formatter<'_>, bytes: &[u8]) -> fmt::Result {
	bytes.iter().try_for_each(|b| write!(f, "{b:02X}"))
}

#[derive(Clone, Eq, PartialEq, Hash)]
pub(crate) struct Salt([u8; 16]);

impl Salt {
	pub(crate) fn new_random(rng: &mut Rng) -> Self {
		Self(rng.random())
	}

	/// The salt in `bytes`, if they are exactly 16.
	pub(crate) fn try_from(bytes: &[u8]) -> Option<Salt> {
		bytes.try_into().ok().map(Salt)
	}

	pub(crate) fn generate_stream_iv_for(&self, seq_number: SeqNumber) -> StreamInitializationVector {
		/* HaiCrypt-TP CTR mode IV (128-bit): (all these are in bytes)
		 *    0   1   2   3   4   5  6   7   8   9   10  11  12  13  14  15
		 * +---+---+---+---+---+---+---+---+---+---+---+---+---+---+---+---+
		 * |                   0s                  |      pki      |  ctr  |
		 * +---+---+---+---+---+---+---+---+---+---+---+---+---+---+---+---+
		 *                            XOR
		 * +---+---+---+---+---+---+---+---+---+---+---+---+---+---+
		 * |                         nonce                         +
		 * +---+---+---+---+---+---+---+---+---+---+---+---+---+---+
		 *
		 * pki    (32-bit): packet index (sequence number)
		 * ctr    (16-bit): block counter
		 * nonce (112-bit): number used once (first 14 bytes of salt)
		 */
		let mut out = [0; 16];
		out[0..14].copy_from_slice(&self.0[..14]);

		for (i, b) in seq_number.as_raw().to_be_bytes().iter().enumerate() {
			out[i + 10] ^= *b;
		}

		StreamInitializationVector(out)
	}

	pub(crate) fn as_slice(&self) -> &[u8] {
		&self.0
	}
}

impl Debug for Salt {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "Salt(0x")?;
		write_hex(f, &self.0)?;
		write!(f, ")")
	}
}

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct StreamInitializationVector([u8; 16]);

impl StreamInitializationVector {
	pub(crate) fn as_bytes(&self) -> &[u8; 16] {
		&self.0
	}
}

impl Debug for StreamInitializationVector {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(f, "StreamIV(0x")?;
		write_hex(f, &self.0)?;
		write!(f, ")")
	}
}

/// An AES key, whose `Debug` hides it and which is zeroed on drop.
#[derive(Clone, Eq, PartialEq, Hash)]
pub(crate) enum EncryptionKey {
	Bytes16([u8; 16]),
	Bytes24([u8; 24]),
	Bytes32([u8; 32]),
}

impl EncryptionKey {
	/// A random key of `size`, AES-128 if unspecified.
	pub(crate) fn new_random(size: KeySize, rng: &mut Rng) -> Self {
		use EncryptionKey::*;
		match size {
			KeySize::AES128 | KeySize::Unspecified => Bytes16(rng.random()),
			KeySize::AES192 => Bytes24(rng.random()),
			KeySize::AES256 => Bytes32(rng.random()),
		}
	}

	/// The key in `bytes`, if they are 16, 24, or 32.
	pub(crate) fn try_from(bytes: &[u8]) -> Option<EncryptionKey> {
		use EncryptionKey::*;
		Some(match bytes.len() {
			16 => Bytes16(bytes.try_into().ok()?),
			24 => Bytes24(bytes.try_into().ok()?),
			32 => Bytes32(bytes.try_into().ok()?),
			_ => return None,
		})
	}

	pub(crate) fn size(&self) -> KeySize {
		match self {
			EncryptionKey::Bytes16(_) => KeySize::AES128,
			EncryptionKey::Bytes24(_) => KeySize::AES192,
			EncryptionKey::Bytes32(_) => KeySize::AES256,
		}
	}

	/// A one-way digest that recognizes this key without keeping it.
	pub(crate) fn digest(&self) -> KeyDigest {
		KeyDigest(Sha1::digest(self.as_bytes()).into())
	}

	pub(crate) fn as_bytes(&self) -> &[u8] {
		use EncryptionKey::*;
		match self {
			Bytes16(key) => &key[..],
			Bytes24(key) => &key[..],
			Bytes32(key) => &key[..],
		}
	}
}

impl Drop for EncryptionKey {
	fn drop(&mut self) {
		match self {
			EncryptionKey::Bytes16(key) => key.zeroize(),
			EncryptionKey::Bytes24(key) => key.zeroize(),
			EncryptionKey::Bytes32(key) => key.zeroize(),
		}
	}
}

/// The SHA-1 digest of an [`EncryptionKey`], which stands in for a key that must be recognized
/// after it is zeroized.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct KeyDigest([u8; 20]);

#[cfg(test)]
impl AsRef<[u8]> for KeyDigest {
	fn as_ref(&self) -> &[u8] {
		&self.0
	}
}

/// The block cipher a stream key expands to, kept so a packet costs no key expansion. The
/// `aes` crate zeroes it on drop.
#[derive(Clone)]
enum BlockCipher {
	Aes128(Aes128),
	Aes192(Aes192),
	Aes256(Aes256),
}

/// A stream encryption key with its expanded cipher, which equality and hashing skip: it is
/// a pure function of the key.
#[derive(Clone)]
pub(crate) struct StreamKey {
	key: EncryptionKey,
	cipher: BlockCipher,
}

impl StreamKey {
	pub(crate) fn new(key: EncryptionKey) -> Self {
		let cipher = match &key {
			EncryptionKey::Bytes16(k) => BlockCipher::Aes128(Aes128::new(k.into())),
			EncryptionKey::Bytes24(k) => BlockCipher::Aes192(Aes192::new(k.into())),
			EncryptionKey::Bytes32(k) => BlockCipher::Aes256(Aes256::new(k.into())),
		};
		Self { key, cipher }
	}

	pub(crate) fn key(&self) -> &EncryptionKey {
		&self.key
	}

	/// Applies the AES-CTR keystream at `iv` to `data`, which encrypts and decrypts alike.
	pub(crate) fn apply(&self, iv: &StreamInitializationVector, data: &mut [u8]) {
		let iv = iv.as_bytes().into();
		match &self.cipher {
			BlockCipher::Aes128(c) => {
				ctr::Ctr64BE::<&Aes128>::from_core(ctr::CtrCore::inner_iv_init(c, iv)).apply_keystream(data)
			}
			BlockCipher::Aes192(c) => {
				ctr::Ctr64BE::<&Aes192>::from_core(ctr::CtrCore::inner_iv_init(c, iv)).apply_keystream(data)
			}
			BlockCipher::Aes256(c) => {
				ctr::Ctr64BE::<&Aes256>::from_core(ctr::CtrCore::inner_iv_init(c, iv)).apply_keystream(data)
			}
		}
	}
}

impl PartialEq for StreamKey {
	fn eq(&self, other: &Self) -> bool {
		self.key == other.key
	}
}

impl Eq for StreamKey {}

impl Hash for StreamKey {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.key.hash(state);
	}
}

impl Debug for StreamKey {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		self.key.fmt(f)
	}
}

impl Debug for EncryptionKey {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		use EncryptionKey::*;
		match self {
			Bytes16(_) => f.debug_struct("EncryptionKey::Bytes16"),
			Bytes24(_) => f.debug_struct("EncryptionKey::Bytes24"),
			Bytes32(_) => f.debug_struct("EncryptionKey::Bytes32"),
		}
		.finish()
	}
}

/// The key that wraps the stream keys, derived from the passphrase and salt.
#[derive(Clone, Eq, PartialEq, Hash)]
pub(crate) struct KeyEncryptionKey(EncryptionKey);

impl KeyEncryptionKey {
	/// libsrt's PBKDF2 rounds, `HAICRYPT_PBKDF2_ITER_CNT`.
	const ROUNDS: u32 = 2048;

	/// Derives the key of `size` as libsrt does: PBKDF2-HMAC-SHA1 over the last 8 bytes of the
	/// salt.
	/// <https://github.com/Haivision/srt/blob/2ef4ef003c2006df1458de6d47fbe3d2338edf69/haicrypt/hcrypt_sa.c#L69-L103>
	pub(crate) fn new(passphrase: &Passphrase, size: KeySize, salt: &Salt) -> Self {
		fn derive<const N: usize>(passphrase: &Passphrase, salt: &Salt) -> Zeroizing<[u8; N]> {
			let mut key = Zeroizing::new([0u8; N]);
			pbkdf2::pbkdf2_hmac::<Sha1>(passphrase.as_bytes(), &salt.0[8..], KeyEncryptionKey::ROUNDS, &mut *key);
			key
		}

		use EncryptionKey::*;
		KeyEncryptionKey(match size {
			KeySize::AES128 | KeySize::Unspecified => Bytes16(*derive(passphrase, salt)),
			KeySize::AES192 => Bytes24(*derive(passphrase, salt)),
			KeySize::AES256 => Bytes32(*derive(passphrase, salt)),
		})
	}

	/// Wraps `keys`, a whole number of 8-byte blocks, into 8 more bytes.
	pub(crate) fn wrap(&self, keys: &[u8]) -> Option<Vec<u8>> {
		let mut wrapped = vec![0; keys.len() + 8];
		use EncryptionKey::*;
		match &self.0 {
			Bytes16(k) => AesKw::<Aes128>::new(k.into()).wrap_key(keys, &mut wrapped),
			Bytes24(k) => AesKw::<Aes192>::new(k.into()).wrap_key(keys, &mut wrapped),
			Bytes32(k) => AesKw::<Aes256>::new(k.into()).wrap_key(keys, &mut wrapped),
		}
		.ok()?;
		Some(wrapped)
	}

	/// Unwraps keys that `wrap` produced under the same key, or `None` if they fail the
	/// integrity check, as under the wrong passphrase.
	pub(crate) fn unwrap(&self, wrapped: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
		let mut keys = Zeroizing::new(vec![0; wrapped.len().checked_sub(8)?]);
		use EncryptionKey::*;
		match &self.0 {
			Bytes16(k) => AesKw::<Aes128>::new(k.into()).unwrap_key(wrapped, &mut keys[..]),
			Bytes24(k) => AesKw::<Aes192>::new(k.into()).unwrap_key(wrapped, &mut keys[..]),
			Bytes32(k) => AesKw::<Aes256>::new(k.into()).unwrap_key(wrapped, &mut keys[..]),
		}
		.ok()?;
		Some(keys)
	}

	#[cfg(test)]
	fn as_bytes(&self) -> &[u8] {
		self.0.as_bytes()
	}
}

impl Debug for KeyEncryptionKey {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		use EncryptionKey::*;
		match &self.0 {
			Bytes16(_) => f.debug_struct("KeyEncryptionKey::Bytes16"),
			Bytes24(_) => f.debug_struct("KeyEncryptionKey::Bytes24"),
			Bytes32(_) => f.debug_struct("KeyEncryptionKey::Bytes32"),
		}
		.finish()
	}
}

#[cfg(test)]
mod test {
	use super::*;

	fn passphrase(text: &str) -> Passphrase {
		Passphrase::try_from(text.to_string()).unwrap()
	}

	#[test]
	fn kek_generate() {
		// this is an example taken from the reference impl
		let expected_kek = &hex::decode(b"08F2758F41E4244D00057C9CEBEB95FC").unwrap()[..];
		let salt = Salt::try_from(&hex::decode(b"7D59759C2B1A3F0B06C7028790C81C7D").unwrap()[..]).unwrap();

		let kek = KeyEncryptionKey::new(&passphrase("password123"), KeySize::AES128, &salt);

		assert_eq!(kek.as_bytes(), expected_kek);

		// ensure that secrets don't make it into any logs
		assert_eq!(format!("{kek:?}"), "KeyEncryptionKey::Bytes16");
		assert_eq!(format!("{:?}", kek.0), "EncryptionKey::Bytes16");

		let mut rng = crate::rng::test_rng();
		assert_ne!(Salt::new_random(&mut rng), Salt::new_random(&mut rng));
	}

	#[test]
	fn generate_iv() {
		// example from the reference implementation
		let salt = Salt::try_from(&hex::decode(b"87647f8a2361fb1a9e692de576985949").unwrap()[..]).unwrap();
		let expected_iv = hex::decode(b"87647f8a2361fb1a9e6907af1b810000").unwrap();

		let iv = salt.generate_stream_iv_for(SeqNumber::new_truncate(709520665));

		assert_eq!(&iv.as_bytes()[..], &expected_iv[..]);

		assert_eq!(format!("{iv:?}"), "StreamIV(0x87647F8A2361FB1A9E6907AF1B810000)");
		assert_eq!(format!("{salt:?}"), "Salt(0x87647F8A2361FB1A9E692DE576985949)");
	}

	/// RFC 3394 section 4.1: 128 bits of key data wrapped with a 128-bit key.
	#[test]
	fn wrap_round_trips() {
		let kek = KeyEncryptionKey(
			EncryptionKey::try_from(&hex::decode("000102030405060708090A0B0C0D0E0F").unwrap()).unwrap(),
		);
		let keys = hex::decode("00112233445566778899AABBCCDDEEFF").unwrap();
		let wrapped = kek.wrap(&keys).unwrap();
		assert_eq!(
			wrapped,
			hex::decode("1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5").unwrap()
		);
		assert_eq!(kek.unwrap(&wrapped).as_deref(), Some(&keys));

		let mut tampered = wrapped.clone();
		tampered[3] ^= 1;
		assert_eq!(kek.unwrap(&tampered), None);
		assert_eq!(kek.unwrap(&wrapped[..7]), None);
		assert_eq!(kek.unwrap(&wrapped[..9]), None);
	}
}
