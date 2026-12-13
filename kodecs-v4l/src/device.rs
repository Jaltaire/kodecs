use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;
use std::{io, mem};

use crate::capability::Capabilities;
use crate::sys::*;
use crate::v4l2;

/// Linux capture device abstraction
pub struct Device {
	/// Raw handle
	pub(crate) handle: Arc<Handle>,
}

impl Device {
	/// Opens `/dev/video{index}`.
	pub fn new(index: usize) -> io::Result<Self> {
		Self::with_path(format!("/dev/video{index}"))
	}

	/// Opens the device node at `path`, such as `/dev/video0`.
	pub fn with_path<P: AsRef<Path>>(path: P) -> io::Result<Self> {
		let fd = v4l2::open(&path, libc::O_RDWR | libc::O_NONBLOCK)?;
		Ok(Device {
			handle: Arc::new(Handle::new(fd)),
		})
	}

	/// Returns the raw device handle
	pub fn handle(&self) -> Arc<Handle> {
		self.handle.clone()
	}

	/// Returns video4linux framework defined information such as card, driver, etc.
	pub fn query_caps(&self) -> io::Result<Capabilities> {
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

/// Device handle for low-level access.
///
/// Acquiring a handle facilitates (possibly mutating) interactions with the device.
///
/// Dropping the last one closes the device.
pub struct Handle {
	fd: OwnedFd,
}

impl Handle {
	pub(crate) fn new(fd: OwnedFd) -> Self {
		Self { fd }
	}

	/// Returns the raw file descriptor
	pub fn fd(&self) -> std::os::raw::c_int {
		self.fd.as_raw_fd()
	}

	/// Polls the file descriptor for I/O events
	///
	/// # Arguments
	///
	/// * `events`  - The events you are interested in (e.g. POLLIN)
	///
	/// * `timeout` - Timeout in milliseconds. A value of zero returns immediately,
	///   even if the fd is not ready. A negative value means infinite timeout (blocking).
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

#[cfg(test)]
mod test;
