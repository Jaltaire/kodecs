use std::{fmt, str};

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
/// A four-character pixel format code, such as `YUYV` or `MJPG`.
///
/// The kernel's `u32` form packs the first character in the low byte.
pub struct FourCC {
	/// The four characters, first one first
	pub repr: [u8; 4],
}

impl FourCC {
	/// A pixelformat from its four characters, such as `b"YUYV"`.
	pub fn new(repr: &[u8; 4]) -> FourCC {
		FourCC { repr: *repr }
	}
}

impl fmt::Display for FourCC {
	/// Writes nothing for a code that isn't UTF-8.
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(str::from_utf8(&self.repr).unwrap_or_default())
	}
}

impl From<u32> for FourCC {
	fn from(code: u32) -> Self {
		FourCC::new(&code.to_le_bytes())
	}
}

impl From<FourCC> for u32 {
	fn from(fourcc: FourCC) -> Self {
		Self::from_le_bytes(fourcc.repr)
	}
}
