//! The RBSP bit reader (7.2): fixed-length and Exp-Golomb codes (9.1), and emulation
//! prevention removal (7.4.1).

#[cfg(verus_keep_ghost)]
use vstd::arithmetic::power2::{lemma_pow2_strictly_increases, lemma_pow2_unfold, lemma2_to64, pow2};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Why a NAL unit failed to parse.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(verus_keep_ghost), derive(thiserror::Error))]
#[non_exhaustive]
pub enum Error {
	/// The RBSP ended before a syntax element it requires.
	#[cfg_attr(not(verus_keep_ghost), error("the RBSP ended early"))]
	Eof,
	/// The RBSP has no `rbsp_stop_one_bit`.
	#[cfg_attr(not(verus_keep_ghost), error("no rbsp_stop_one_bit"))]
	NoStopBit,
	/// An Exp-Golomb code was longer than 32 bits.
	#[cfg_attr(not(verus_keep_ghost), error("Exp-Golomb code too long"))]
	Golomb,
	/// A syntax element was outside the range the specification allows.
	#[cfg_attr(not(verus_keep_ghost), error("a syntax element is out of range"))]
	Range,
	/// The raw input exceeds the byte budget.
	#[cfg_attr(not(verus_keep_ghost), error("the NAL unit exceeds the byte budget"))]
	Budget,
	/// The stream needs more than its level allows (Table A-1).
	#[cfg_attr(not(verus_keep_ghost), error("the stream exceeds its level's limits"))]
	Level,
	/// The stream uses a feature the parser leaves out (slice groups, data partitions B and C, or
	/// the SVC and MVC extensions), that `Sps::check_decoder_scope` finds outside the decoder's,
	/// or that `Decoder` doesn't decode yet: SP and SI slices, data partition A, scaling
	/// matrices, and the 8x8 transform.
	#[cfg_attr(not(verus_keep_ghost), error("unsupported H.264 feature"))]
	Unsupported,
	/// A parameter set refers to one the parser has not seen.
	#[cfg_attr(not(verus_keep_ghost), error("missing parameter set"))]
	Missing,
	/// A slice or reference marking command names a reference picture the decoder doesn't hold,
	/// or the stream holds more reference pictures than it declares.
	#[cfg_attr(not(verus_keep_ghost), error("missing or excess reference picture"))]
	Reference,
	/// A picture's slices don't cover it in order: some are missing, or arrive out of order.
	#[cfg_attr(not(verus_keep_ghost), error("a picture's slices are missing or out of order"))]
	Incomplete,
	/// A picture would be output after one that follows it in output order: the stream breaks
	/// its declared `max_num_reorder_frames` or `max_dec_frame_buffering`.
	#[cfg_attr(not(verus_keep_ghost), error("a picture would be output out of order"))]
	Order,
}

/// Reads bits from a payload after emulation prevention has been removed.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug)]
pub struct BitReader<'a> {
	data: &'a [u8],
	/// The next bit to read, counted from the first byte's most significant bit.
	pos: usize,
	/// The exclusive bit limit, set to the stop bit for RBSP syntax.
	end: usize,
}

#[cfg(verus_keep_ghost)]
verus! {
impl<'a> BitReader<'a> {
	/// The reader's invariant: it never points past its data.
	pub closed spec fn wf(&self) -> bool {
		self.pos <= self.end && self.end <= self.data.len() * 8 && self.data.len() <= usize::MAX / 8
	}

	/// The number of bits left before the stop bit.
	pub closed spec fn remaining(&self) -> nat {
		(self.end - self.pos) as nat
	}
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<'a> BitReader<'a> {
	/// Reads a length-delimited payload, including its last bit (e.g. an SEI message).
	#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok(reader) ==> reader.wf(),))]
	pub fn new(data: &'a [u8]) -> Result<Self, Error> {
		if data.len() > usize::MAX / 8 {
			return Err(Error::Range);
		}
		Ok(Self {
			data,
			pos: 0,
			end: data.len() * 8,
		})
	}

	/// Skips `count` bits. A truncated field leaves the cursor in place.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires old(self).wf(), ensures final(self).wf(),))]
	pub fn skip_bits(&mut self, count: usize) -> Result<(), Error> {
		if count > self.end - self.pos {
			return Err(Error::Eof);
		}
		self.pos += count;
		Ok(())
	}

	/// Reads `rbsp`, refusing one without a stop bit. Only a slice's RBSP may end in zero
	/// bytes, its `cabac_zero_word`s (7.3.2.10).
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		ensures
			r matches Ok(reader) ==> reader.wf(),
	))]
	pub(crate) fn rbsp(rbsp: &'a [u8], slice: bool) -> Result<Self, Error> {
		if rbsp.len() > usize::MAX / 8 {
			return Err(Error::Range);
		}
		if !slice && !rbsp.is_empty() && rbsp[rbsp.len() - 1] == 0 {
			return Err(Error::Range);
		}
		let mut n = rbsp.len();
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				n <= rbsp.len(),
			decreases n,
		))]
		while n > 0 && rbsp[n - 1] == 0 {
			n -= 1;
		}
		if n == 0 {
			return Err(Error::NoStopBit);
		}
		let last = rbsp[n - 1];
		let mut zeros: u8 = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				zeros <= 7,
			decreases 7 - zeros,
		))]
		while zeros < 7 && (last >> zeros) & 1 == 0 {
			zeros += 1;
		}
		Ok(BitReader {
			data: rbsp,
			pos: 0,
			end: (n - 1) * 8 + (7 - zeros as usize),
		})
	}

	/// Whether syntax remains before the trailing bits (`more_rbsp_data()`, 7.2).
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			self.wf(),
	))]
	pub fn more_data(&self) -> bool {
		self.pos < self.end
	}

	/// Whether the reader sits on a byte boundary (`byte_aligned()`, 7.2).
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			self.wf(),
	))]
	pub fn byte_aligned(&self) -> bool {
		self.pos.is_multiple_of(8)
	}

	/// Number of RBSP bits consumed.
	#[cfg_attr(verus_keep_ghost, verus_spec(n => requires self.wf(), ensures n <= usize::MAX - 7,))]
	pub fn position(&self) -> usize {
		self.pos
	}

	/// Reads one bit.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			r is Ok ==> final(self).remaining() + 1 == old(self).remaining(),
	))]
	pub fn read_bit(&mut self) -> Result<bool, Error> {
		if self.pos >= self.end {
			return Err(Error::Eof);
		}
		let byte = self.data[self.pos / 8];
		let shift = (7 - self.pos % 8) as u8;
		self.pos += 1;
		Ok((byte >> shift) & 1 == 1)
	}

	/// Reads `u(n)`, an `n`-bit unsigned integer, most significant bit first.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> (v as nat) < pow2(n as nat),
	))]
	pub fn read_bits(&mut self, n: u32) -> Result<u32, Error> {
		if n > 32 {
			return Err(Error::Range);
		}
		let mut v: u64 = 0;
		let mut i: u32 = 0;
		proof! {
			lemma2_to64();
		}
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				i <= n <= 32,
				(v as nat) < pow2(i as nat),
				pow2(32) == 0x1_0000_0000,
			decreases n - i,
		))]
		while i < n {
			let bit = self.read_bit()?;
			proof! {
				lemma_pow2_unfold((i + 1) as nat);
				if i + 1 < 32 {
					lemma_pow2_strictly_increases((i + 1) as nat, 32);
				}
			}
			v = v * 2 + if bit { 1 } else { 0 };
			i += 1;
		}
		Ok(v as u32)
	}

	/// The next `n` bits, up to 32, as [`read_bits`](Self::read_bits) would return them, without
	/// consuming them; bits past the stop bit read as zeros, so no code matches them.
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			self.wf(),
			n <= 32,
	))]
	#[cfg(feature = "decode")]
	pub(crate) fn peek_bits(&self, n: u32) -> u32 {
		let left = self.end - self.pos;
		let mut v: u32 = 0;
		let mut i: u32 = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				left == self.end - self.pos,
				i <= n <= 32,
			decreases n - i,
		))]
		while i < n {
			let bit = if (i as usize) < left {
				let at = self.pos + i as usize;
				(self.data[at / 8] >> (7 - at % 8) as u8) & 1
			} else {
				0
			};
			v = (v << 1) | bit as u32;
			i += 1;
		}
		v
	}

	/// Reads a flag, `u(1)`.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
	))]
	pub fn flag(&mut self) -> Result<bool, Error> {
		self.read_bit()
	}

	/// Reads `ue(v)`, an unsigned Exp-Golomb code, up to the 32-bit range (9.1).
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> v < u32::MAX,
	))]
	pub fn read_ue(&mut self) -> Result<u32, Error> {
		// `base` is 2^zeros - 1, the smallest value with that many leading zeros.
		let mut zeros: u32 = 0;
		let mut base: u32 = 0;
		proof! {
			lemma2_to64();
		}
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				zeros <= 31,
				base as nat + 1 == pow2(zeros as nat),
			decreases 31 - zeros,
		))]
		loop {
			if self.read_bit()? {
				break;
			}
			if zeros == 31 {
				return Err(Error::Golomb);
			}
			proof! {
				lemma_pow2_unfold((zeros + 1) as nat);
				lemma2_to64();
				lemma_pow2_strictly_increases(zeros as nat, 31);
			}
			base = base * 2 + 1;
			zeros += 1;
		}
		let suffix = self.read_bits(zeros)?;
		proof! {
			lemma2_to64();
			if zeros < 31 {
				lemma_pow2_strictly_increases(zeros as nat, 31);
			}
		}
		Ok(base + suffix)
	}

	/// Reads `ue(v)`, refusing a value over `max`.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> v <= max,
	))]
	pub fn read_ue_max(&mut self, max: u32) -> Result<u32, Error> {
		let v = self.read_ue()?;
		if v > max {
			return Err(Error::Range);
		}
		Ok(v)
	}

	/// Reads `se(v)`, a signed Exp-Golomb code (9.1.1).
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> v > i32::MIN,
	))]
	pub fn read_se(&mut self) -> Result<i32, Error> {
		let k = self.read_ue()?;
		// 1, 2, 3, 4, ... map to 1, -1, 2, -2, ...
		let magnitude = (k / 2 + k % 2) as i32;
		Ok(if k % 2 == 1 { magnitude } else { -magnitude })
	}

	/// Reads `se(v)`, refusing a value outside `min..=max`.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> min <= v <= max,
	))]
	pub fn read_se_bounded(&mut self, min: i32, max: i32) -> Result<i32, Error> {
		let v = self.read_se()?;
		if v < min || v > max {
			return Err(Error::Range);
		}
		Ok(v)
	}
}

/// Removes emulation prevention bytes (7.4.1), turning a NAL unit's payload into its RBSP, and
/// refuses the byte sequences 7.4.1 forbids: 0x000000 to 0x000002, and 0x000003 followed by a
/// byte over 3.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
	ensures
		r matches Ok(v) ==> v.len() <= ebsp.len() <= max_bytes,
))]
pub fn unescape(ebsp: &[u8], max_bytes: usize) -> Result<Vec<u8>, Error> {
	if ebsp.len() > max_bytes {
		return Err(Error::Budget);
	}
	let (out, status) = unescape_prefix(ebsp);
	status?;
	Ok(out)
}

/// Removes emulation prevention bytes as [`unescape`] does, but stops at the first sequence
/// 7.4.1 forbids, returning the RBSP before it with the error, so a reader can use syntax that
/// precedes the damage.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r.0.len() <= ebsp.len(),))]
pub fn unescape_prefix(ebsp: &[u8]) -> (Vec<u8>, Result<(), Error>) {
	let mut out: Vec<u8> = Vec::with_capacity(ebsp.len());
	// Zero bytes just written, saturating at two.
	let mut zeros: u8 = 0;
	let mut i: usize = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			i <= ebsp.len(),
			out.len() <= i,
			zeros <= 2,
		decreases ebsp.len() - i,
	))]
	while i < ebsp.len() {
		let byte = ebsp[i];
		if zeros == 2 && byte < 3 {
			return (out, Err(Error::Range));
		}
		if zeros == 2 && byte == 3 {
			if i + 1 < ebsp.len() && ebsp[i + 1] > 3 {
				return (out, Err(Error::Range));
			}
			zeros = 0;
		} else {
			out.push(byte);
			zeros = if byte == 0 {
				if zeros < 2 { zeros + 1 } else { 2 }
			} else {
				0
			};
		}
		i += 1;
	}
	(out, Ok(()))
}

/// Appends an RBSP to `out` with emulation prevention (7.4.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	ensures old(out).len() <= final(out).len() <= old(out).len() + 2 * rbsp.len(),
))]
pub fn escape(rbsp: &[u8], out: &mut Vec<u8>) {
	let mut zeros: u8 = 0;
	let mut i = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant i <= rbsp.len(), zeros <= 2, old(out).len() + i <= out.len() <= old(out).len() + 2 * i - zeros,
		decreases rbsp.len() - i,
	))]
	while i < rbsp.len() {
		let byte = rbsp[i];
		if zeros == 2 && byte <= 3 {
			out.push(3);
			zeros = 0;
		}
		out.push(byte);
		zeros = if byte == 0 { zeros + 1 } else { 0 };
		i += 1;
	}
	// A final cabac_zero_word must survive Annex B trailing-zero removal (7.4.1).
	if zeros == 2 {
		out.push(3);
	}
}
