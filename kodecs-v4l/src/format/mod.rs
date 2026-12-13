use std::{fmt, mem};

use crate::sys::*;

/// Formats a driver offers.
pub mod description;
pub use description::Description;

/// Four-character pixel format codes.
pub mod fourcc;
pub use fourcc::FourCC;

#[derive(Debug, Copy, Clone)]
/// A single-planar image format, negotiated with
/// [`Capture::set_format`](crate::video::Capture::set_format).
pub struct Format {
	/// Width in pixels
	pub width: u32,
	/// Height in pixels
	pub height: u32,
	/// Pixel format code
	pub fourcc: FourCC,
	/// Bytes per line, padding included (the luma plane's for planar YUV), or
	/// zero for a compressed format
	pub stride: u32,
	/// Bytes a buffer needs to hold one image, the most a frame can occupy
	pub size: u32,
}

impl Format {
	/// A capture format request; the driver fills in stride and size.
	pub const fn new(width: u32, height: u32, fourcc: FourCC) -> Self {
		Format {
			width,
			height,
			fourcc,
			stride: 0,
			size: 0,
		}
	}
}

impl fmt::Display for Format {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(f, "width          : {}", self.width)?;
		writeln!(f, "height         : {}", self.height)?;
		writeln!(f, "fourcc         : {}", self.fourcc)?;
		writeln!(f, "stride         : {}", self.stride)?;
		writeln!(f, "size           : {}", self.size)?;
		Ok(())
	}
}

impl From<v4l2_pix_format> for Format {
	fn from(fmt: v4l2_pix_format) -> Self {
		Self {
			width: fmt.width,
			height: fmt.height,
			fourcc: FourCC::from(fmt.pixelformat),
			stride: fmt.bytesperline,
			size: fmt.sizeimage,
		}
	}
}

impl From<Format> for v4l2_pix_format {
	fn from(format: Format) -> Self {
		Self {
			width: format.width,
			height: format.height,
			pixelformat: format.fourcc.into(),
			bytesperline: format.stride,
			sizeimage: format.size,
			// SAFETY: `v4l2_pix_format` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		}
	}
}
