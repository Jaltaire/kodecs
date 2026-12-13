/// Capture streaming parameters such as the frame interval.
pub mod parameters;
pub use parameters::Parameters;

use std::{io, mem};

use crate::buffer::Type;
use crate::device::Device;
use crate::format::{Description as FormatDescription, Format};
use crate::sys::*;
use crate::v4l2;
use crate::video::traits::Capture;

impl Capture for Device {
	fn enum_formats(&self) -> io::Result<Vec<FormatDescription>> {
		let mut formats = Vec::new();
		for index in 0..=u32::MAX {
			let mut desc = v4l2_fmtdesc {
				index,
				type_: Type::VideoCapture as u32,
				// SAFETY: `v4l2_fmtdesc` is integers, valid as zeros.
				..unsafe { mem::zeroed() }
			};
			// SAFETY: the fd is open while `self` lives, and ENUM_FMT reads and
			// writes one `v4l2_fmtdesc`.
			match unsafe { v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_ENUM_FMT, (&raw mut desc).cast()) } {
				Ok(()) => formats.push(desc.into()),
				Err(err) if err.raw_os_error() == Some(libc::EINVAL) => break,
				Err(err) => return Err(err),
			}
		}
		Ok(formats)
	}

	fn format(&self) -> io::Result<Format> {
		// SAFETY: all-zero is a valid `v4l2_format` (its pointers null), G_FMT
		// reads and writes one, and for a capture type it fills `pix`.
		unsafe {
			let mut fmt: v4l2_format = mem::zeroed();
			fmt.type_ = Type::VideoCapture as u32;
			v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_G_FMT, (&raw mut fmt).cast())?;
			Ok(fmt.fmt.pix.into())
		}
	}

	fn set_format(&self, format: &Format) -> io::Result<Format> {
		// SAFETY: as in `format`, with S_FMT.
		unsafe {
			let mut fmt: v4l2_format = mem::zeroed();
			fmt.type_ = Type::VideoCapture as u32;
			fmt.fmt.pix = (*format).into();
			v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_S_FMT, (&raw mut fmt).cast())?;
			Ok(fmt.fmt.pix.into())
		}
	}

	fn params(&self) -> io::Result<Parameters> {
		// SAFETY: `v4l2_streamparm` is integers, valid as zeros; G_PARM reads
		// and writes one, and for a capture type it fills `capture`.
		unsafe {
			let mut v4l2_params = v4l2_streamparm {
				type_: Type::VideoCapture as u32,
				..mem::zeroed()
			};
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_G_PARM,
				&mut v4l2_params as *mut _ as *mut std::os::raw::c_void,
			)?;

			Ok(Parameters::from(v4l2_params.parm.capture))
		}
	}

	fn set_params(&self, params: &Parameters) -> io::Result<Parameters> {
		// SAFETY: as in `params`, with S_PARM. Zeroing first initializes the
		// union bytes past `capture`, which the kernel copies in too.
		unsafe {
			let mut v4l2_params = v4l2_streamparm {
				type_: Type::VideoCapture as u32,
				..mem::zeroed()
			};
			v4l2_params.parm.capture = (*params).into();
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_S_PARM,
				&mut v4l2_params as *mut _ as *mut std::os::raw::c_void,
			)?;
		}

		self.params()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn enum_formats_propagates_ioctl_errors() {
		let dev = Device::with_path("/dev/null").unwrap();
		assert_eq!(dev.enum_formats().unwrap_err().raw_os_error(), Some(libc::ENOTTY));
	}

	mod vivid {
		use crate::video::Capture;
		use crate::Format;

		#[test]
		#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
		fn capture_negotiates_an_enumerated_format() {
			let device = crate::io::vivid_node();
			let formats = device.enum_formats().unwrap();
			let requested = Format::new(63, 47, formats[0].fourcc);
			let actual = device.set_format(&requested).unwrap();
			let active = device.format().unwrap();
			assert_eq!(actual.fourcc, requested.fourcc);
			assert_eq!(
				(actual.width, actual.height, actual.fourcc, actual.stride, actual.size),
				(active.width, active.height, active.fourcc, active.stride, active.size)
			);
		}
	}
}
