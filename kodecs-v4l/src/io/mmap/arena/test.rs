use super::*;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A shared mapping of `len` bytes of a memfd named uniquely in this
/// process, standing in for a device buffer, and that name.
///
/// Tests run as threads of one process, so another thread can map a
/// freed address again at once; only this file's name in
/// `/proc/self/maps` says whether this mapping is still there.
fn memfd(len: usize) -> (Mapping, String) {
	static NEXT: AtomicUsize = AtomicUsize::new(0);
	let name = format!("kodecs-v4l-arena-{}", NEXT.fetch_add(1, Ordering::Relaxed));
	let c_name = std::ffi::CString::new(name.clone()).unwrap();
	let fd = unsafe { libc::memfd_create(c_name.as_ptr(), libc::MFD_CLOEXEC) };
	assert!(fd >= 0, "memfd_create: {}", io::Error::last_os_error());
	let fd = unsafe { OwnedFd::from_raw_fd(fd) };
	assert_eq!(unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) }, 0);
	let ptr = unsafe {
		libc::mmap(
			std::ptr::null_mut(),
			len,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED,
			fd.as_raw_fd(),
			0,
		)
	};
	assert_ne!(ptr, libc::MAP_FAILED);
	(unsafe { Mapping::new(NonNull::new(ptr.cast()).unwrap(), len) }, name)
}

/// Whether the memfd `name` is still mapped anywhere in this process.
fn mapped(name: &str) -> bool {
	let maps = std::fs::read_to_string("/proc/self/maps").expect("read /proc/self/maps");
	let path = format!("/memfd:{name}");
	// The kernel marks a memfd's path `(deleted)`, as it has no link.
	maps.lines()
		.any(|line| line.trim_end_matches(" (deleted)").ends_with(&path))
}

#[test]
fn arena_drop_unmaps_every_buffer() {
	let dev_null = Arc::new(Handle::new(
		v4l2::open("/dev/null", libc::O_RDWR).expect("open /dev/null"),
	));
	let mut arena = Arena::new(&dev_null, buffer::Type::VideoCapture).expect("claim the queue");
	// /dev/null is no V4L2 device, so it cannot grant buffers.
	assert!(arena.allocate(4).is_err());
	assert!(!arena.requested);

	let (small, small_name) = memfd(4096);
	let (large, large_name) = memfd(8192);
	arena.bufs.push(small);
	arena.bufs.push(large);
	assert_eq!(arena.len(), 2);
	assert_eq!(arena.get(1).unwrap().len(), 8192);
	// A driver can report any index; one past the end must not panic.
	assert_eq!(arena.get(2).unwrap_err().kind(), io::ErrorKind::InvalidData);
	assert_eq!(arena.get(u32::MAX).unwrap_err().kind(), io::ErrorKind::InvalidData);
	assert!(mapped(&small_name) && mapped(&large_name));

	drop(arena);
	assert!(!mapped(&small_name));
	assert!(!mapped(&large_name));
}

#[test]
fn mmap_offsets_never_wrap_negative() {
	assert_eq!(mmap_offset(0x1000).unwrap(), 0x1000);
	let top = mmap_offset(0x8000_0000);
	if size_of::<libc::off_t>() == 4 {
		assert_eq!(top.unwrap_err().kind(), io::ErrorKind::InvalidData);
	} else {
		assert_eq!(top.unwrap().to_string(), "2147483648");
	}
}
