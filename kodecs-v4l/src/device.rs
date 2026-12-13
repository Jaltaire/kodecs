use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::{io, mem};

use crate::buffer;
use crate::capability::Capabilities;
use crate::sys::*;
use crate::v4l2;

/// An open V4L2 device node.
///
/// It shares its file descriptor with each stream opened on it through a
/// [`Handle`], so dropping the device closes the node only once every such
/// stream has dropped too.
pub struct Device {
	pub(crate) handle: Arc<Handle>,
}

impl Device {
	/// Opens `/dev/video{index}`.
	pub fn new(index: usize) -> io::Result<Self> {
		Self::with_path(format!("/dev/video{index}"))
	}

	/// Opens the device node at `path`, such as `/dev/video0`, for reading and
	/// writing without blocking.
	pub fn with_path<P: AsRef<Path>>(path: P) -> io::Result<Self> {
		let fd = v4l2::open(&path, libc::O_RDWR | libc::O_NONBLOCK)?;
		Ok(Device {
			handle: Arc::new(Handle::new(fd)),
		})
	}

	/// Returns a shared reference to the open file descriptor, for raw
	/// [`v4l2`] calls.
	pub fn handle(&self) -> Arc<Handle> {
		self.handle.clone()
	}

	/// Queries the node's driver, name, and capabilities (`VIDIOC_QUERYCAP`).
	pub fn query_caps(&self) -> io::Result<Capabilities> {
		// SAFETY: all-zero is a valid `v4l2_capability`, the fd is open while
		// `self` lives, and QUERYCAP writes one `v4l2_capability`.
		unsafe {
			let mut v4l2_caps: v4l2_capability = mem::zeroed();
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_QUERYCAP,
				&mut v4l2_caps as *mut _ as *mut std::os::raw::c_void,
			)?;

			Ok(Capabilities::from(v4l2_caps))
		}
	}
}

/// The open file descriptor of a device node, shared by its [`Device`] and
/// streams.
///
/// Dropping the last reference closes the node.
pub struct Handle {
	fd: OwnedFd,
	/// One bit per [`buffer::Type`] whose queue a stream holds, since a second
	/// stream's `VIDIOC_REQBUFS` would silently replace the first's buffers.
	queues: AtomicU32,
}

impl Handle {
	pub(crate) fn new(fd: OwnedFd) -> Self {
		Self {
			fd,
			queues: AtomicU32::new(0),
		}
	}

	/// Claims the `buf_type` queue for one stream until the [`Claim`] drops,
	/// failing with [`io::ErrorKind::ResourceBusy`] while another holds it.
	pub(crate) fn claim(self: &Arc<Self>, buf_type: buffer::Type) -> io::Result<Claim> {
		// Every `Type` discriminant is below 32.
		let bit = 1 << buf_type as u32;
		if self.queues.fetch_or(bit, Ordering::AcqRel) & bit != 0 {
			return Err(io::Error::new(
				io::ErrorKind::ResourceBusy,
				format!("a stream already holds the {buf_type:?} queue"),
			));
		}
		Ok(Claim {
			handle: self.clone(),
			bit,
		})
	}

	/// Returns the raw file descriptor, open while this handle lives.
	///
	/// The handle owns it: never close it, and stop using it once the handle
	/// drops. Raw calls that change state a stream relies on, such as
	/// `VIDIOC_STREAMOFF` or `VIDIOC_REQBUFS`, break that stream: its later
	/// calls fail or read stale buffers.
	pub fn fd(&self) -> std::os::raw::c_int {
		self.fd.as_raw_fd()
	}

	/// Waits until the file descriptor reports one of `events`, a `libc::POLL*`
	/// mask such as `POLLIN`, or an error or hangup. Returns 1 when it's ready
	/// and 0 on timeout; which events fired (`revents`) isn't exposed.
	///
	/// `timeout` is in milliseconds: zero returns at once, and a negative value
	/// waits forever.
	///
	/// A signal that interrupts a finite wait ends it as a timeout, returning
	/// zero early rather than restarting and outliving the timeout; an
	/// infinite wait restarts.
	pub fn poll(&self, events: i16, timeout: i32) -> io::Result<i32> {
		loop {
			let mut fds = [libc::pollfd {
				fd: self.fd(),
				events,
				revents: 0,
			}];
			// SAFETY: `fds` is one valid `pollfd`, and its length is the count passed.
			match unsafe { libc::poll(fds.as_mut_ptr(), 1, timeout) } {
				-1 => {
					let err = io::Error::last_os_error();
					if err.kind() != io::ErrorKind::Interrupted {
						return Err(err);
					}
					if timeout >= 0 {
						return Ok(0);
					}
				}
				// Zero means the wait timed out, one that the fd saw activity.
				ret => return Ok(ret),
			}
		}
	}
}

/// One stream's hold on a queue of a [`Handle`], released on drop.
pub(crate) struct Claim {
	handle: Arc<Handle>,
	bit: u32,
}

impl Claim {
	pub(crate) fn handle(&self) -> &Handle {
		&self.handle
	}
}

impl Drop for Claim {
	fn drop(&mut self) {
		self.handle.queues.fetch_and(!self.bit, Ordering::AcqRel);
	}
}

#[cfg(test)]
mod test;
