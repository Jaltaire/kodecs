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

	// SAFETY: `c_path` is a NUL-terminated string that outlives the call.
	let fd = unsafe { libc::open(c_path.as_ptr(), flags | libc::O_CLOEXEC) };
	if fd == -1 {
		Err(io::Error::last_os_error())
	} else {
		// SAFETY: open just returned this fd, and nothing else owns it.
		Ok(unsafe { OwnedFd::from_raw_fd(fd) })
	}
}

/// Calls `ioctl(2)` with a V4L2 `request`, a [`vidioc`] code, and `argp`
/// pointing at its argument. Errors carry errno.
///
/// # Safety
///
/// - `fd` must be an open file descriptor; one that isn't a V4L2 node
///   typically fails with `ENOTTY`.
/// - `argp` must point at one initialized value of the type `request` names
///   (its `_IOR`/`_IOW`/`_IOWR` parameter in [`vidioc`]), valid for reads and
///   for writes the kernel makes back into it, as must any pointers inside
///   it, such as a multi-planar `v4l2_buffer`'s plane array.
/// - The call must not let the kernel write memory that Rust code still
///   borrows, such as by queueing a buffer whose frame a
///   [`Stream`](crate::io::mmap::Stream) has lent out.
/// - Memory the driver keeps using after the call returns, such as a
///   `V4L2_MEMORY_USERPTR` buffer it queues, must stay allocated and free of
///   conflicting Rust access until the driver releases it, by a dequeue or
///   `VIDIOC_STREAMOFF`.
///
/// # Example
///
/// ```no_run
/// use std::mem;
/// use std::os::fd::AsRawFd;
///
/// use kodecs_v4l::sys::*;
/// use kodecs_v4l::v4l2;
///
/// let fd = v4l2::open("/dev/video0", libc::O_RDWR)?;
/// // SAFETY: `v4l2_capability` is integers, valid as zeros.
/// let mut caps: v4l2_capability = unsafe { mem::zeroed() };
/// // SAFETY: `fd` is an open V4L2 node, and QUERYCAP writes one `v4l2_capability`.
/// unsafe { v4l2::ioctl(fd.as_raw_fd(), v4l2::vidioc::VIDIOC_QUERYCAP, (&raw mut caps).cast())? };
/// # Ok::<(), std::io::Error>(())
/// ```
pub unsafe fn ioctl(
	fd: std::os::raw::c_int,
	request: vidioc::_IOC_TYPE,
	argp: *mut std::os::raw::c_void,
) -> io::Result<()> {
	// SAFETY: the caller upholds this function's contract.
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

/// Calls `mmap(2)`, which maps a buffer into this process at the cookie
/// `VIDIOC_QUERYBUF` reports as its offset. Errors carry errno.
///
/// # Safety
///
/// - With `MAP_FIXED` in `flags`, the range at `start` must be the caller's
///   to replace, as the new mapping discards what was there. Otherwise
///   `start` is only a hint, and null lets the kernel pick.
/// - The caller owns the returned mapping of `length` bytes until it calls
///   [`munmap`], and must not touch it afterward. While the buffer is queued
///   with the driver, the device may write it at any time, so Rust code may
///   hold no reference to it then.
pub unsafe fn mmap(
	start: *mut std::os::raw::c_void,
	length: usize,
	prot: std::os::raw::c_int,
	flags: std::os::raw::c_int,
	fd: std::os::raw::c_int,
	offset: libc::off_t,
) -> io::Result<*mut std::os::raw::c_void> {
	// SAFETY: the caller upholds this function's contract.
	let ret = unsafe { libc::mmap(start, length, prot, flags, fd, offset) };
	if ret as usize == usize::MAX {
		Err(io::Error::last_os_error())
	} else {
		Ok(ret)
	}
}

/// Calls `munmap(2)`. Errors carry errno.
///
/// # Safety
///
/// `start` and `length` must cover only mappings the caller owns, such as one
/// from [`mmap`], and nothing may access that range afterward.
pub unsafe fn munmap(start: *mut std::os::raw::c_void, length: usize) -> io::Result<()> {
	// SAFETY: the caller upholds this function's contract.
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
