/// Why a NAL unit failed to parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The NAL unit ended before a syntax element it requires.
	#[error("the NAL unit ended early")]
	Eof,

	/// An exp-Golomb code was longer than 32 bits.
	#[error("exp-Golomb code too long")]
	Golomb,

	/// A syntax element was outside the range the specification allows.
	#[error("{value} is outside {min}..={max}")]
	Range {
		/// The value read.
		value: i64,
		/// The smallest allowed value.
		min: i64,
		/// The largest allowed value.
		max: i64,
	},

	/// A value does not fit the field it is read into.
	#[error("{0} does not fit its field")]
	Fit(i64),

	/// A syntax element broke a constraint of the specification.
	#[error("invalid {0}")]
	Invalid(&'static str),

	/// The bitstream uses a feature this crate does not parse.
	#[error("unsupported {0}")]
	Unsupported(&'static str),

	/// The NAL unit is not of the type the call parses.
	#[error("unexpected NAL unit type {0:?}")]
	NalType(crate::NaluType),

	/// A picture parameter set names a sequence parameter set the parser has not seen.
	#[error("missing SPS {0}")]
	MissingSps(u8),

	/// A slice names a picture parameter set the parser has not seen.
	#[error("missing PPS {0}")]
	MissingPps(u8),

	/// No Annex B start code was found.
	#[error("no start code")]
	NoStartCode,

	/// The NAL unit is larger than the caller's byte budget.
	#[error("the NAL unit exceeds the byte budget")]
	Budget,

	/// The picture is larger than its level allows (A.4.1).
	#[error("the picture exceeds its level's limits")]
	Level,
}

/// A result using this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
