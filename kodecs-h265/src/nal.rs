use std::borrow::Cow;
use std::io::Cursor;

use crate::{Error, Result};

/// `nal_unit_type` (Table 7-1).
#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
#[non_exhaustive]
pub enum NaluType {
	/// A trailing picture that is not a sub-layer reference (`TRAIL_N`).
	TrailN,
	/// A trailing picture (`TRAIL_R`).
	TrailR,
	/// A temporal sub-layer access picture that is not a sub-layer reference (`TSA_N`).
	TsaN,
	/// A temporal sub-layer access picture (`TSA_R`).
	TsaR,
	/// A step-wise temporal sub-layer access picture that is not a sub-layer reference (`STSA_N`).
	StsaN,
	/// A step-wise temporal sub-layer access picture (`STSA_R`).
	StsaR,
	/// A random access decodable leading picture that is not a sub-layer reference (`RADL_N`).
	RadlN,
	/// A random access decodable leading picture (`RADL_R`).
	RadlR,
	/// A random access skipped leading picture that is not a sub-layer reference (`RASL_N`).
	RaslN,
	/// A random access skipped leading picture (`RASL_R`).
	RaslR,
	/// A broken link access picture that may have leading pictures (`BLA_W_LP`).
	BlaWLp,
	/// A broken link access picture with only decodable leading pictures (`BLA_W_RADL`).
	BlaWRadl,
	/// A broken link access picture with no leading pictures (`BLA_N_LP`).
	BlaNLp,
	/// An IDR picture with decodable leading pictures (`IDR_W_RADL`).
	IdrWRadl,
	/// An IDR picture with no leading pictures (`IDR_N_LP`).
	IdrNLp,
	/// A clean random access picture (`CRA_NUT`).
	Cra,
	/// A video parameter set (`VPS_NUT`).
	Vps,
	/// A sequence parameter set (`SPS_NUT`).
	Sps,
	/// A picture parameter set (`PPS_NUT`).
	Pps,
	/// An access unit delimiter (`AUD_NUT`).
	Aud,
	/// The end of a sequence (`EOS_NUT`).
	Eos,
	/// The end of the bitstream (`EOB_NUT`).
	Eob,
	/// Filler data (`FD_NUT`).
	Fd,
	/// Supplemental enhancement information before the slices (`PREFIX_SEI_NUT`).
	PrefixSei,
	/// Supplemental enhancement information after the slices (`SUFFIX_SEI_NUT`).
	SuffixSei,
	/// A type the specification reserves: 10 to 15, 22 to 31, or 41 to 47.
	Reserved(u8),
	/// A type the specification leaves unspecified: 48 to 63.
	Unspecified(u8),
}

impl NaluType {
	/// The type a 6-bit `nal_unit_type` names; higher bits are ignored.
	pub fn new(nal_unit_type: u8) -> Self {
		match nal_unit_type & 0x3f {
			0 => Self::TrailN,
			1 => Self::TrailR,
			2 => Self::TsaN,
			3 => Self::TsaR,
			4 => Self::StsaN,
			5 => Self::StsaR,
			6 => Self::RadlN,
			7 => Self::RadlR,
			8 => Self::RaslN,
			9 => Self::RaslR,
			16 => Self::BlaWLp,
			17 => Self::BlaWRadl,
			18 => Self::BlaNLp,
			19 => Self::IdrWRadl,
			20 => Self::IdrNLp,
			21 => Self::Cra,
			32 => Self::Vps,
			33 => Self::Sps,
			34 => Self::Pps,
			35 => Self::Aud,
			36 => Self::Eos,
			37 => Self::Eob,
			38 => Self::Fd,
			39 => Self::PrefixSei,
			40 => Self::SuffixSei,
			unspecified @ 48.. => Self::Unspecified(unspecified),
			reserved => Self::Reserved(reserved),
		}
	}

	/// The `nal_unit_type` value.
	pub fn value(self) -> u8 {
		match self {
			Self::TrailN => 0,
			Self::TrailR => 1,
			Self::TsaN => 2,
			Self::TsaR => 3,
			Self::StsaN => 4,
			Self::StsaR => 5,
			Self::RadlN => 6,
			Self::RadlR => 7,
			Self::RaslN => 8,
			Self::RaslR => 9,
			Self::BlaWLp => 16,
			Self::BlaWRadl => 17,
			Self::BlaNLp => 18,
			Self::IdrWRadl => 19,
			Self::IdrNLp => 20,
			Self::Cra => 21,
			Self::Vps => 32,
			Self::Sps => 33,
			Self::Pps => 34,
			Self::Aud => 35,
			Self::Eos => 36,
			Self::Eob => 37,
			Self::Fd => 38,
			Self::PrefixSei => 39,
			Self::SuffixSei => 40,
			Self::Reserved(value) | Self::Unspecified(value) => value,
		}
	}

	/// Whether the type is a VCL NAL unit type (0 to 31), reserved ones included.
	pub fn is_vcl(self) -> bool {
		self.value() < 32
	}

	/// Whether the type is an intra random access point picture: BLA, IDR, CRA, or the
	/// reserved 22 and 23.
	pub fn is_irap(self) -> bool {
		(16..=23).contains(&self.value())
	}

	/// Whether the type is an IDR picture.
	pub fn is_idr(self) -> bool {
		matches!(self, Self::IdrWRadl | Self::IdrNLp)
	}

	/// Whether the type is a BLA picture.
	pub fn is_bla(self) -> bool {
		matches!(self, Self::BlaWLp | Self::BlaWRadl | Self::BlaNLp)
	}

	/// Whether the type is a CRA picture.
	pub fn is_cra(self) -> bool {
		self == Self::Cra
	}

	/// Whether the type is a RADL picture.
	pub fn is_radl(self) -> bool {
		matches!(self, Self::RadlN | Self::RadlR)
	}

	/// Whether the type is a RASL picture.
	pub fn is_rasl(self) -> bool {
		matches!(self, Self::RaslN | Self::RaslR)
	}

	/// Whether the type is a sub-layer non-reference picture: an even type up to 14.
	pub fn is_slnr(self) -> bool {
		let value = self.value();
		value <= 14 && value.is_multiple_of(2)
	}

	/// Whether the NAL unit holds a slice segment [`crate::Parser::parse_slice_header`] reads:
	/// any VCL type the specification defines.
	pub fn is_slice(self) -> bool {
		matches!(self.value(), 0..=9 | 16..=21)
	}
}

/// The bytes of a NAL unit header (7.3.1.2).
const HEADER_LEN: usize = 2;

/// A NAL unit header (7.3.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NaluHeader {
	/// `nal_unit_type`.
	pub type_: NaluType,
	/// `nuh_layer_id`: 0 for the base layer.
	pub nuh_layer_id: u8,
	/// `nuh_temporal_id_plus1`, never 0.
	pub nuh_temporal_id_plus1: u8,
}

impl NaluHeader {
	/// Parses the two header bytes that open a NAL unit, refusing a set `forbidden_zero_bit`
	/// and a `nuh_temporal_id_plus1` of 0 (7.4.2.2).
	pub fn parse(bytes: &[u8]) -> Result<Self> {
		let [first, second, ..] = *bytes else {
			return Err(Error::Eof);
		};
		if first & 0x80 != 0 {
			return Err(Error::Invalid("forbidden_zero_bit"));
		}
		let nuh_temporal_id_plus1 = second & 0x07;
		if nuh_temporal_id_plus1 == 0 {
			return Err(Error::Invalid("nuh_temporal_id_plus1"));
		}
		Ok(Self {
			type_: NaluType::new(first >> 1),
			nuh_layer_id: (first & 1) << 5 | second >> 3,
			nuh_temporal_id_plus1,
		})
	}

	/// `TemporalId`: the NAL unit's temporal sub-layer.
	pub fn nuh_temporal_id(&self) -> u8 {
		self.nuh_temporal_id_plus1 - 1
	}

	/// Whether the NAL unit ends a sequence or the bitstream, holding nothing after its header.
	pub fn is_end(&self) -> bool {
		matches!(self.type_, NaluType::Eos | NaluType::Eob)
	}
}

/// One NAL unit, borrowed from or owning its bytes.
#[derive(Debug, Clone)]
pub struct Nalu<'a> {
	/// The parsed header.
	pub header: NaluHeader,
	/// The NAL unit from its header, without start code or trailing zero bytes.
	data: Cow<'a, [u8]>,
}

impl<'a> Nalu<'a> {
	/// A NAL unit already split from its stream: `nal` opens with the header. Trailing zero
	/// bytes, which belong to the stream (7.4.2, B.2), are left out, as is anything after the
	/// header of an end of sequence or bitstream. A `nal` longer than `max_bytes` is
	/// [`Error::Budget`].
	pub fn new(nal: &'a [u8], max_bytes: usize) -> Result<Self> {
		if nal.len() > max_bytes {
			return Err(Error::Budget);
		}
		let end = nal.iter().rposition(|&byte| byte != 0).map_or(0, |last| last + 1);
		let header = NaluHeader::parse(&nal[..end])?;
		let end = if header.is_end() { HEADER_LEN } else { end };
		Ok(Self {
			header,
			data: Cow::Borrowed(&nal[..end]),
		})
	}

	/// Finds the next Annex B NAL unit at or after the cursor and moves the cursor past it.
	/// An empty unit or one whose header is invalid is skipped, so an error means the stream
	/// holds no more. The budget counts every byte from the cursor to the next three-byte
	/// start code but the start code itself: any bytes before it, the unit, and its trailing
	/// zeros, including the zero that opens a four-byte start code. Past `max_bytes` that is
	/// [`Error::Budget`], which moves the cursor to the end, having scanned no further.
	pub fn next(cursor: &mut Cursor<&'a [u8]>, max_bytes: usize) -> Result<Self> {
		let stream: &'a [u8] = cursor.get_ref();
		let pos = usize::try_from(cursor.position()).map_err(|_| Error::NoStartCode)?;
		let mut rest = stream.get(pos..).ok_or(Error::NoStartCode)?;
		loop {
			let unit = kodecs_h264::split_annex_b(&mut rest, max_bytes);
			cursor.set_position((stream.len() - rest.len()) as u64);
			let unit = unit.map_err(|_| Error::Budget)?.ok_or(Error::NoStartCode)?;
			if let Ok(nalu) = Self::new(unit, max_bytes) {
				return Ok(nalu);
			}
		}
	}

	/// The NAL unit's payload, after its header.
	pub fn payload(&self) -> &[u8] {
		&self.as_ref()[HEADER_LEN..]
	}

	/// Copies the bytes, so the NAL unit outlives its stream.
	pub fn into_owned(self) -> Nalu<'static> {
		Nalu {
			header: self.header,
			data: Cow::Owned(self.data.into_owned()),
		}
	}
}

impl AsRef<[u8]> for Nalu<'_> {
	/// The NAL unit, header included and start code excluded.
	fn as_ref(&self) -> &[u8] {
		&self.data
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const MAX_BYTES: usize = 1 << 20;

	#[test]
	fn every_type_round_trips() {
		for value in 0..64 {
			assert_eq!(NaluType::new(value).value(), value);
		}
	}

	#[test]
	fn the_header_names_its_layer_and_sub_layer() {
		// An SPS in layer 1 of temporal sub-layer 0, as MV-HEVC's second view sends it.
		let header = NaluHeader::parse(&[0x42, 0x09]).unwrap();
		assert_eq!(header.type_, NaluType::Sps);
		assert_eq!(header.nuh_layer_id, 1);
		assert_eq!(header.nuh_temporal_id(), 0);
		// The top bit of the layer id sits in the first byte.
		assert_eq!(NaluHeader::parse(&[0x43, 0x01]).unwrap().nuh_layer_id, 32);
	}

	#[test]
	fn a_malformed_header_is_refused() {
		assert_eq!(
			NaluHeader::parse(&[0xc2, 0x01]),
			Err(Error::Invalid("forbidden_zero_bit"))
		);
		assert_eq!(
			NaluHeader::parse(&[0x42, 0x00]),
			Err(Error::Invalid("nuh_temporal_id_plus1"))
		);
		assert_eq!(NaluHeader::parse(&[0x42]), Err(Error::Eof));
	}

	#[test]
	fn annex_b_splits_on_start_codes() {
		let stream = [
			0, 0, 0, 1, 0x40, 0x01, 1, 2, 0, 0, 0, 1, 0x42, 0x01, 3, 0, 0, 1, 0x26, 0x01, 4, 5, 0,
		];
		let mut cursor = Cursor::new(&stream[..]);
		let vps = Nalu::next(&mut cursor, MAX_BYTES).unwrap();
		assert_eq!(vps.header.type_, NaluType::Vps);
		assert_eq!(vps.as_ref(), [0x40, 0x01, 1, 2]);
		let sps = Nalu::next(&mut cursor, MAX_BYTES).unwrap();
		assert_eq!(sps.payload(), [3]);
		let idr = Nalu::next(&mut cursor, MAX_BYTES).unwrap();
		assert!(idr.header.type_.is_idr());
		assert_eq!(idr.payload(), [4, 5]);
		assert_eq!(Nalu::next(&mut cursor, MAX_BYTES).unwrap_err(), Error::NoStartCode);
	}

	/// A start code with too little after it ends the stream, not a panic.
	#[test]
	fn a_trailing_start_code_ends_the_stream() {
		let mut cursor = Cursor::new(&[0, 0, 1][..]);
		assert_eq!(Nalu::next(&mut cursor, MAX_BYTES).unwrap_err(), Error::NoStartCode);
		let mut cursor = Cursor::new(&[0, 0, 1, 0x40][..]);
		assert_eq!(Nalu::next(&mut cursor, MAX_BYTES).unwrap_err(), Error::NoStartCode);
		assert_eq!(Nalu::new(&[0, 0], MAX_BYTES).unwrap_err(), Error::Eof);
	}

	/// A unit whose header is invalid, as a damaged stream carries, is skipped and the units
	/// after it still found.
	#[test]
	fn an_invalid_header_is_skipped() {
		let stream = [0, 0, 1, 0xc0, 0x01, 7, 0, 0, 1, 0x42, 0x00, 7, 0, 0, 1, 0x42, 0x01, 3];
		let mut cursor = Cursor::new(&stream[..]);
		let sps = Nalu::next(&mut cursor, MAX_BYTES).unwrap();
		assert_eq!(sps.header.type_, NaluType::Sps);
		assert_eq!(sps.payload(), [3]);
		assert_eq!(Nalu::next(&mut cursor, MAX_BYTES).unwrap_err(), Error::NoStartCode);
	}

	/// An empty unit between start codes is skipped, and an end of sequence keeps only its
	/// header.
	#[test]
	fn an_empty_unit_is_skipped() {
		let stream = [0, 0, 1, 0, 0, 0, 1, 0x48, 0x01, 0, 0, 1, 0x42, 0x01, 3, 0, 0];
		let mut cursor = Cursor::new(&stream[..]);
		let end = Nalu::next(&mut cursor, MAX_BYTES).unwrap();
		assert_eq!(end.header.type_, NaluType::Eos);
		assert_eq!(end.as_ref(), [0x48, 0x01]);
		assert_eq!(Nalu::next(&mut cursor, MAX_BYTES).unwrap().payload(), [3]);
		assert_eq!(Nalu::next(&mut cursor, MAX_BYTES).unwrap_err(), Error::NoStartCode);
		assert_eq!(Nalu::new(&[0x48, 0x01, 7], MAX_BYTES).unwrap().as_ref(), [0x48, 0x01]);
	}

	#[test]
	fn types_classify() {
		assert!(NaluType::Cra.is_irap() && NaluType::Reserved(23).is_irap());
		assert!(!NaluType::Reserved(24).is_irap() && NaluType::Reserved(24).is_vcl());
		assert!(NaluType::TrailN.is_slnr() && NaluType::Reserved(14).is_slnr());
		assert!(!NaluType::TrailR.is_slnr() && !NaluType::BlaWLp.is_slnr());
		assert!(NaluType::Cra.is_slice() && !NaluType::Reserved(22).is_slice());
	}

	/// A unit over the budget is refused, and the search for its end stops there.
	#[test]
	fn an_oversized_unit_is_refused() {
		let stream = [0, 0, 1, 0x42, 0x01, 3, 4, 5, 0, 0, 1, 0x42, 0x01, 3];
		let mut cursor = Cursor::new(&stream[..]);
		assert_eq!(Nalu::next(&mut cursor, 4).unwrap_err(), Error::Budget);
		assert_eq!(cursor.position(), stream.len() as u64);
		let mut cursor = Cursor::new(&stream[..]);
		assert_eq!(Nalu::next(&mut cursor, 5).unwrap().payload(), [3, 4, 5]);
		assert_eq!(Nalu::new(&[0x42, 0x01, 3], 2).unwrap_err(), Error::Budget);
	}
}
