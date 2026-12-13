use bitflags::bitflags;
use std::fmt;

bitflags! {
	/// Streaming-parameter capabilities (`V4L2_CAP_*` in `v4l2_captureparm`);
	/// unknown bits from a newer kernel are kept.
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Capabilities: u32 {
		/// The driver honors a requested frame interval
		const TIME_PER_FRAME    = 0x1000;
	}
}

impl From<u32> for Capabilities {
	fn from(caps: u32) -> Self {
		Self::from_bits_retain(caps)
	}
}

impl From<Capabilities> for u32 {
	fn from(capabilities: Capabilities) -> Self {
		capabilities.bits()
	}
}

impl fmt::Display for Capabilities {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(self, f)
	}
}
