use crate::{Error, Result};

/// The RBSP of a NAL unit payload of at most `max_bytes`, its emulation prevention bytes
/// removed by kodecs-h264, whose exp-Golomb and emulation prevention syntax H.265 shares.
pub(crate) fn rbsp(payload: &[u8], max_bytes: usize) -> Result<Vec<u8>> {
	kodecs_h264::unescape(payload, max_bytes).map_err(|err| match err {
		kodecs_h264::Error::Budget => Error::Budget,
		_ => Error::Invalid("emulation_prevention_three_byte"),
	})
}

/// The RBSP of `payload` up to any byte sequence 7.4.1 forbids, for syntax that precedes damage
/// elsewhere in the NAL unit: a parameter set's id, or a slice's header before its data.
pub(crate) fn rbsp_prefix(payload: &[u8]) -> Vec<u8> {
	kodecs_h264::unescape_prefix(payload).0
}

/// The emulation prevention bytes in `payload` before the byte at `rbsp_offset` of its RBSP.
pub(crate) fn epb_before(payload: &[u8], rbsp_offset: usize) -> usize {
	let (mut zeros, mut read, mut epb) = (0, 0, 0);
	for &byte in payload {
		if zeros == 2 && byte == 3 {
			zeros = 0;
			epb += 1;
			continue;
		}
		if read == rbsp_offset {
			break;
		}
		read += 1;
		zeros = if byte == 0 { zeros + 1 } else { 0 };
	}
	epb
}

/// kodecs-h264's reader over an RBSP, kept out of this crate's API so that replacing it is no
/// breaking change here.
pub(crate) struct BitReader<'a> {
	rbsp: &'a [u8],
	inner: kodecs_h264::BitReader<'a>,
}

/// This crate's error for one the reader returns.
fn error(err: kodecs_h264::Error) -> Error {
	match err {
		kodecs_h264::Error::Eof => Error::Eof,
		kodecs_h264::Error::Golomb => Error::Golomb,
		// The reader returns none of the H.264 parser's own errors.
		_ => Error::Invalid("bitstream"),
	}
}

impl Clone for BitReader<'_> {
	fn clone(&self) -> Self {
		let mut copy = Self::new(self.rbsp);
		copy.skip_bits(self.position()).expect("within the RBSP");
		copy
	}
}

impl<'a> BitReader<'a> {
	/// Reads RBSP bytes, which carry no emulation prevention.
	pub fn new(rbsp: &'a [u8]) -> Self {
		let inner = kodecs_h264::BitReader::new(rbsp).expect("a slice's bits fit in usize");
		Self { rbsp, inner }
	}

	pub fn read_bit(&mut self) -> Result<bool> {
		self.inner.read_bit().map_err(error)
	}

	pub fn read_bits<U: TryFrom<u32>>(&mut self, n: u32) -> Result<U> {
		let value = self.inner.read_bits(n).map_err(error)?;
		U::try_from(value).map_err(|_| Error::Fit(value.into()))
	}

	pub fn skip_bits(&mut self, n: usize) -> Result<()> {
		self.inner.skip_bits(n).map_err(error)
	}

	pub fn read_ue<U: TryFrom<u32>>(&mut self) -> Result<U> {
		let value = self.inner.read_ue().map_err(error)?;
		U::try_from(value).map_err(|_| Error::Fit(value.into()))
	}

	pub fn read_ue_bounded<U: TryFrom<u32>>(&mut self, min: u32, max: u32) -> Result<U> {
		bounded(self.inner.read_ue().map_err(error)?, min, max)
	}

	pub fn read_ue_max<U: TryFrom<u32>>(&mut self, max: u32) -> Result<U> {
		self.read_ue_bounded(0, max)
	}

	pub fn read_se_bounded<U: TryFrom<i32>>(&mut self, min: i32, max: i32) -> Result<U> {
		bounded(self.inner.read_se().map_err(error)?, min, max)
	}

	/// The RBSP bits read.
	pub fn position(&self) -> usize {
		self.inner.position()
	}

	/// The RBSP bits not yet read.
	pub fn num_bits_left(&self) -> usize {
		self.rbsp.len() * 8 - self.position()
	}

	pub fn byte_aligned(&self) -> bool {
		self.inner.byte_aligned()
	}

	/// `more_rbsp_data()` (7.2): whether a set bit follows the next one, so the next is not the
	/// stop bit. Without any set bit there is no stop bit, and so no data either.
	pub fn has_more_rbsp_data(&self) -> bool {
		let mut ahead = self.clone();
		if ahead.read_bit().is_err() {
			return false;
		}
		while !ahead.byte_aligned() {
			match ahead.read_bit() {
				Ok(true) => return true,
				Ok(false) => {}
				Err(_) => return false,
			}
		}
		self.rbsp[ahead.position() / 8..].iter().any(|&byte| byte != 0)
	}

	/// Reads `rbsp_trailing_bits()` (7.3.2.11), refusing anything after them but zero bytes.
	pub fn finish(mut self) -> Result<()> {
		ensure(self.read_bit()?, "rbsp_stop_one_bit")?;
		let mut zeros = true;
		while !self.byte_aligned() {
			zeros &= !self.read_bit()?;
		}
		let rest = &self.rbsp[self.position() / 8..];
		ensure(
			zeros && rest.iter().all(|&byte| byte == 0),
			"data after rbsp_trailing_bits",
		)
	}
}

fn bounded<T: Copy + Ord + Into<i64>, U: TryFrom<T>>(value: T, min: T, max: T) -> Result<U> {
	if !(min..=max).contains(&value) {
		return Err(Error::Range {
			value: value.into(),
			min: min.into(),
			max: max.into(),
		});
	}
	U::try_from(value).map_err(|_| Error::Fit(value.into()))
}

/// `Ceil(Log2(n))`, the width of a fixed-length index into `n` entries.
pub(crate) fn ceil_log2(n: u32) -> u32 {
	match n {
		0 | 1 => 0,
		n => 32 - (n - 1).leading_zeros(),
	}
}

/// Skips `*_extension_data_flag` bits, which decoders ignore (7.4.3), then reads the trailing
/// bits: everything before the last set bit, the stop bit, is extension data.
pub(crate) fn finish_with_extension_data(mut r: BitReader) -> Result<()> {
	// The last set bit, found from the end a byte at a time so long padding costs O(1) per byte.
	let stop = r
		.rbsp
		.iter()
		.rposition(|&byte| byte != 0)
		.map(|at| 8 * at + 7 - r.rbsp[at].trailing_zeros() as usize)
		.filter(|&stop| stop >= r.position())
		.ok_or(Error::Invalid("rbsp_stop_one_bit"))?;
	r.skip_bits(stop - r.position())?;
	r.finish()
}

/// Reads a `ue(v)` of at most `max`, refusing a larger one when `check` is set and otherwise
/// clamping it to `max`.
pub(crate) fn ue_max<U: TryFrom<u32>>(r: &mut BitReader, max: u32, check: bool) -> Result<U> {
	let value = match check {
		true => r.read_ue_max(max)?,
		false => r.read_ue::<u32>()?.min(max),
	};
	U::try_from(value).map_err(|_| Error::Fit(value.into()))
}

/// Fails with [`Error::Invalid`] naming `field` unless `valid`.
pub(crate) fn ensure(valid: bool, field: &'static str) -> Result<()> {
	match valid {
		true => Ok(()),
		false => Err(Error::Invalid(field)),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn index_widths() {
		for (n, bits) in [(0, 0), (1, 0), (2, 1), (3, 2), (4, 2), (5, 3), (64, 6), (65, 7)] {
			assert_eq!(ceil_log2(n), bits, "{n}");
		}
	}

	#[test]
	fn more_data_needs_a_set_bit_past_the_next() {
		let more = |data: &[u8], skip: usize| {
			let mut r = BitReader::new(data);
			r.skip_bits(skip).unwrap();
			r.has_more_rbsp_data()
		};
		// The stop bit next, then only zeros.
		assert!(!more(&[0b1000_0000, 0x00], 0));
		assert!(!more(&[0b0100_0000], 1));
		// Data before the stop bit, in the same byte and in a later one.
		assert!(more(&[0b0100_0000], 0));
		assert!(more(&[0b1000_0000, 0x01], 0));
		// Zeros with no stop bit at all.
		assert!(!more(&[0x00, 0x00], 0));
		assert!(!more(&[], 0));
	}

	#[test]
	fn extension_data_runs_to_the_stop_bit() {
		let finish = |data: &[u8]| finish_with_extension_data(BitReader::new(data));
		assert_eq!(finish(&[0b1011_0000, 0x00]), Ok(()));
		assert_eq!(finish(&[0x80]), Ok(()));
		assert_eq!(finish(&[0x00, 0x00]), Err(Error::Invalid("rbsp_stop_one_bit")));
		assert_eq!(finish(&[]), Err(Error::Invalid("rbsp_stop_one_bit")));
		// A stop bit before the reader's position is no stop bit.
		let mut r = BitReader::new(&[0b0100_0000, 0x00]);
		r.skip_bits(2).unwrap();
		assert_eq!(finish_with_extension_data(r), Err(Error::Invalid("rbsp_stop_one_bit")));
		// Long extension data and zero padding around the stop bit.
		let mut long = vec![0xff; 1 << 16];
		long.push(0x80);
		long.extend([0; 1 << 10]);
		assert_eq!(finish(&long), Ok(()));
	}
}
