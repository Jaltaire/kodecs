#![warn(missing_docs)]
// The crate is empty off Linux, so its docs, whose links and example need the
// API, apply only there.
#![cfg_attr(not(target_os = "linux"), doc = "Video4Linux 2 bindings, available only on Linux.")]
#![cfg_attr(
	target_os = "linux",
	doc = r#"Safe bindings for the kernel's Video4Linux 2 (v4l2) API, forked from the
`v4l` crate with the `videodev2.h` bindings checked in, so a build needs
neither libclang nor the kernel headers. Device operations use Linux V4L2
directly.

# Overview

Open a device with [`Device::with_path`] or use [`Device::new`] with the index in
its path, such as `0` for `/dev/video0`.

Capture a frame from `/dev/video0` using memory-mapped buffers.

```no_run
use kodecs_v4l::buffer::Type;
use kodecs_v4l::io::mmap::Stream;
use kodecs_v4l::Device;

let dev = Device::new(0)?;
let mut stream = Stream::with_buffers(&dev, Type::VideoCapture, 4)?
    .start()
    .map_err(|(err, _)| err)?;
let (buf, meta) = stream.next_frame()?;
let frame = buf.get(..meta.bytesused as usize).ok_or(std::io::ErrorKind::InvalidData)?;
println!("Frame size: {}, seq: {}, timestamp: {}", frame.len(), meta.sequence, meta.timestamp);
# Ok::<(), std::io::Error>(())
```

# Ownership

A [`Device`] and every stream opened on it share one
[`Handle`](device::Handle), so the device node stays open until the last of
them drops, and a stream may outlive its `Device`. A
[`Stream`](io::mmap::Stream) owns its memory-mapped buffers and lends each
captured frame until the next [`next_frame`](io::mmap::Stream::next_frame)
call; see each for the details.

# Raw access

For ioctls the safe API lacks, such as setting a control, [`sys`] holds the
kernel's structs and [`v4l2`] the unsafe calls and request codes. Pass them
[`Handle::fd`](device::Handle::fd); each call's `# Safety` section states what
the caller must uphold.
"#
)]
#![cfg(target_os = "linux")]

pub mod sys;

/// Raw V4L2 calls and ioctl request codes, for what the safe API leaves out.
pub mod v4l2;

/// Buffer types, flags, and the metadata of a dequeued buffer.
pub mod buffer;
/// What a device node can do, from `VIDIOC_QUERYCAP`.
pub mod capability;
/// Discovery of the video device nodes on this system.
pub mod context;
/// Opening a device node and the file descriptor it shares with its streams.
pub mod device;
/// Pixel formats: the negotiated format, its four-character code, and format descriptions.
pub mod format;
/// Rational numbers for frame intervals.
pub mod fraction;
/// Frame intervals a driver supports, from `VIDIOC_ENUM_FRAMEINTERVALS`.
pub mod frameinterval;
/// Frame sizes a driver supports, from `VIDIOC_ENUM_FRAMESIZES`.
pub mod framesize;
/// How buffers move between the driver and userspace.
pub mod memory;
/// Streaming-parameter flags shared by capture and output.
pub mod parameters;
/// Buffer timestamps.
pub mod timestamp;
/// Video capture: format and parameter negotiation on a [`Device`].
pub mod video;

/// Streaming I/O, which moves frames through buffers the driver fills.
pub mod io;

pub use {
	capability::Capabilities,
	device::Device,
	format::{Format, FourCC},
	fraction::Fraction,
	memory::Memory,
	timestamp::Timestamp,
};

/// A driver's NUL-terminated string field, which may fill the whole array and
/// isn't guaranteed to be UTF-8.
fn c_string(bytes: &[u8]) -> String {
	let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
	String::from_utf8_lossy(&bytes[..len]).into_owned()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn driver_strings_never_panic() {
		assert_eq!(c_string(b"vivid\0\0\0"), "vivid");
		assert_eq!(c_string(b"full"), "full");
		assert_eq!(c_string(b"stale\0junk"), "stale");
		assert_eq!(c_string(b"bad\xff\0"), "bad\u{fffd}");
	}

	#[test]
	fn kernel_flags_survive_conversion() {
		// A newer kernel can return any bit, alone or alongside known flags.
		for raw in (0..32).flat_map(|bit| [1u32 << bit, !(1u32 << bit)]) {
			assert_eq!(u32::from(buffer::Flags::from(raw)), raw);
			assert_eq!(u32::from(capability::Flags::from(raw)), raw);
			assert_eq!(u32::from(format::description::Flags::from(raw)), raw);
			assert_eq!(u32::from(parameters::Capabilities::from(raw)), raw);
			assert_eq!(u32::from(video::capture::parameters::Modes::from(raw)), raw);
		}
	}
}
