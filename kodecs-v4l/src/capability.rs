use bitflags::bitflags;
use std::fmt;

use crate::sys::*;

bitflags! {
	/// What a device node supports (`V4L2_CAP_*`); unknown bits from a newer
	/// kernel are kept.
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Flags: u32 {
		/// Single-planar video capture
		const VIDEO_CAPTURE         = 0x00000001;
		/// Single-planar video output
		const VIDEO_OUTPUT          = 0x00000002;
		/// Video overlay
		const VIDEO_OVERLAY         = 0x00000004;
		/// Raw VBI capture
		const VBI_CAPTURE           = 0x00000010;
		/// Raw VBI output
		const VBI_OUTPUT            = 0x00000020;
		/// Sliced VBI capture
		const SLICED_VBI_CAPTURE    = 0x00000040;
		/// Sliced VBI output
		const SLICED_VBI_OUTPUT     = 0x00000080;
		/// Radio Data System capture
		const RDS_CAPTURE           = 0x00000100;
		/// Overlay on a video output
		const VIDEO_OUTPUT_OVERLAY  = 0x00000200;
		/// Hardware frequency seeking
		const HW_FREQ_SEEK          = 0x00000400;
		/// Radio Data System output
		const RDS_OUTPUT            = 0x00000800;

		/// Multi-planar video capture
		const VIDEO_CAPTURE_MPLANE  = 0x00001000;
		/// Multi-planar video output
		const VIDEO_OUTPUT_MPLANE   = 0x00002000;
		/// Multi-planar memory-to-memory processing, such as a hardware codec
		const VIDEO_M2M_MPLANE      = 0x00004000;
		/// Single-planar memory-to-memory processing
		const VIDEO_M2M             = 0x00008000;

		/// Has a tuner
		const TUNER                 = 0x00010000;
		/// Has audio inputs or outputs
		const AUDIO                 = 0x00020000;
		/// Is a radio receiver
		const RADIO                 = 0x00040000;
		/// Has a modulator
		const MODULATOR             = 0x00080000;

		/// Software-defined radio capture
		const SDR_CAPTURE           = 0x00100000;
		/// Supports the extended pixel format fields
		const EXT_PIX_FORMAT        = 0x00200000;
		/// Software-defined radio output
		const SDR_OUTPUT            = 0x00400000;
		/// Metadata capture
		const META_CAPTURE          = 0x00800000;

		/// Supports `read()` and `write()` I/O
		const READ_WRITE            = 0x01000000;
		/// Supports asynchronous I/O
		const ASYNC_IO              = 0x02000000;
		/// Supports streaming I/O, which [`Stream`](crate::io::mmap::Stream) needs
		const STREAMING             = 0x04000000;
		/// Metadata output
		const META_OUTPUT           = 0x08000000;

		/// Is a touch device
		const TOUCH                 = 0x10000000;

		/// The driver reports per-node capabilities in `device_caps`
		const DEVICE_CAPS           = 0x80000000;
	}
}

impl From<u32> for Flags {
	fn from(flags: u32) -> Self {
		Self::from_bits_retain(flags)
	}
}

impl From<Flags> for u32 {
	fn from(flags: Flags) -> Self {
		flags.bits()
	}
}

impl fmt::Display for Flags {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(self, f)
	}
}

#[derive(Debug)]
/// A device node's identity and capabilities, from
/// [`Device::query_caps`](crate::Device::query_caps).
pub struct Capabilities {
	/// Driver name, such as `uvcvideo` for USB cameras
	pub driver: String,
	/// Device name, such as the camera model
	pub card: String,
	/// Where the device sits, such as `usb-0000:00:14.0-1`
	pub bus: String,
	/// Driver version as (major, minor, patch), usually the kernel's
	pub version: (u8, u8, u8),

	/// The opened node's capability flags, or the whole device's from a
	/// driver too old to report them per node
	pub capabilities: Flags,
}

impl From<v4l2_capability> for Capabilities {
	fn from(cap: v4l2_capability) -> Self {
		Self {
			driver: crate::c_string(&cap.driver),
			card: crate::c_string(&cap.card),
			bus: crate::c_string(&cap.bus_info),
			version: (
				((cap.version >> 16) & 0xff) as u8,
				((cap.version >> 8) & 0xff) as u8,
				(cap.version & 0xff) as u8,
			),
			// `device_caps` is valid only when the driver sets DEVICE_CAPS.
			capabilities: Flags::from(if Flags::from(cap.capabilities).contains(Flags::DEVICE_CAPS) {
				cap.device_caps
			} else {
				cap.capabilities
			}),
		}
	}
}

impl fmt::Display for Capabilities {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(f, "Driver      : {}", self.driver)?;
		writeln!(f, "Card        : {}", self.card)?;
		writeln!(f, "Bus         : {}", self.bus)?;
		writeln!(
			f,
			"Version     : {}.{}.{}",
			self.version.0, self.version.1, self.version.2
		)?;
		writeln!(f, "Capabilities : {}", self.capabilities)?;
		Ok(())
	}
}

#[cfg(test)]
mod test;
