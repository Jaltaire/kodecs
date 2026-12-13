use std::ffi::CString;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::{io, path::Path};

use crate::v4l2::vidioc;

/// Opens the device node at `path` with `open(2)` `flags`, closed when the
/// returned fd drops.
///
/// `O_CLOEXEC` is always added, as `std` does, so a spawned child never
/// inherits the device.
///
/// Errors carry errno. A path holding a NUL byte fails with
/// [`io::ErrorKind::InvalidInput`].
pub fn open<P: AsRef<Path>>(path: P, flags: i32) -> io::Result<OwnedFd> {
	let c_path = CString::new(path.as_ref().as_os_str().as_bytes())
		.map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;

	let fd = unsafe { libc::open(c_path.as_ptr(), flags | libc::O_CLOEXEC) };
	if fd == -1 {
		Err(io::Error::last_os_error())
	} else {
		// SAFETY: open just returned this fd, and nothing else owns it.
		Ok(unsafe { OwnedFd::from_raw_fd(fd) })
	}
}

/// Calls `ioctl(2)`.
///
/// In case of errors, the last OS error will be reported, aka errno on Linux.
/// `request` is a [`vidioc`] code and `argp` points at its argument.
///
/// # Safety
///
/// For maximum flexibility, argp must be a raw pointer. Thus, the entire function is unsafe.
///
/// # Example
///
/// ```
/// use std::mem;
/// use std::os::fd::AsRawFd;
///
/// use kodecs_v4l::sys::*;
/// use kodecs_v4l::v4l2;
///
/// let fd = v4l2::open("/dev/video0", libc::O_RDWR);
/// let mut v4l2_caps: v4l2_capability;
/// unsafe {
///     v4l2_caps = mem::zeroed();
/// }
///
/// if let Ok(fd) = fd {
///     unsafe {
///         v4l2::ioctl(fd.as_raw_fd(), v4l2::vidioc::VIDIOC_QUERYCAP,
///                     &mut v4l2_caps as *mut _ as *mut std::os::raw::c_void);
///     }
/// }
/// ```
pub unsafe fn ioctl(
	fd: std::os::raw::c_int,
	request: vidioc::_IOC_TYPE,
	argp: *mut std::os::raw::c_void,
) -> io::Result<()> {
	// `request` is libc's `Ioctl` type, which the C prototype
	// widens correctly; variadic `syscall` would pass a 32-bit `fd` (and, on
	// musl, a sign-bit `request`) with undefined upper register bits.
	let ret = unsafe { libc::ioctl(fd, request, argp) };

	if ret == -1 {
		Err(io::Error::last_os_error())
	} else {
		Ok(())
	}
}

/// Calls `mmap(2)`.
///
/// In case of errors, the last OS error will be reported, aka errno on Linux.
///
/// # Safety
///
/// Start must be a raw pointer. Thus, the entire function is unsafe.
pub unsafe fn mmap(
	start: *mut std::os::raw::c_void,
	length: usize,
	prot: std::os::raw::c_int,
	flags: std::os::raw::c_int,
	fd: std::os::raw::c_int,
	offset: libc::off_t,
) -> io::Result<*mut std::os::raw::c_void> {
	let ret = unsafe { libc::mmap(start, length, prot, flags, fd, offset) };
	if ret as usize == usize::MAX {
		Err(io::Error::last_os_error())
	} else {
		Ok(ret)
	}
}

/// Calls `munmap(2)`.
///
/// In case of errors, the last OS error will be reported, aka errno on Linux.
///
/// # Safety
///
/// Start must be a raw pointer. Thus, the entire function is unsafe.
pub unsafe fn munmap(start: *mut std::os::raw::c_void, length: usize) -> io::Result<()> {
	let ret = unsafe { libc::munmap(start, length) };
	if ret == -1 {
		Err(io::Error::last_os_error())
	} else {
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn open_rejects_interior_nul() {
		let err = open("/dev/vid\0eo0", libc::O_RDWR).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
	}
}
