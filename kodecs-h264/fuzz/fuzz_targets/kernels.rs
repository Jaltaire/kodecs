#![no_main]

use std::cell::RefCell;

use kodecs_h264::fuzz::{Memory, kernels};
use libfuzzer_sys::fuzz_target;

/// One buffer between two inaccessible pages, so the assembly kernels, which AddressSanitizer
/// cannot instrument, fault on any access outside it too. It keeps its mapping while each buffer
/// fits, so a run costs no system calls.
struct Guarded {
	map: *mut u8,
	/// The whole mapping's length, guards included.
	size: usize,
	/// The page size, read with the first mapping.
	page: usize,
}

impl Guarded {
	const fn new() -> Self {
		Self {
			map: core::ptr::null_mut(),
			size: 0,
			page: 0,
		}
	}

	fn unmap(&mut self) {
		if !self.map.is_null() {
			// SAFETY: `map` and `size` are a mapping `place` made, and no slice into it outlives
			// the `&mut self` it borrowed.
			let unmapped = unsafe { libc::munmap(self.map.cast(), self.size) };
			assert_eq!(unmapped, 0, "munmap failed");
			self.map = core::ptr::null_mut();
		}
	}

	/// Maps `inner` readable and writable bytes between two guard pages.
	fn map(&mut self, inner: usize) {
		self.unmap();
		self.size = inner + 2 * self.page;
		// SAFETY: a fresh anonymous mapping, inaccessible until the mprotect below.
		let map = unsafe {
			libc::mmap(
				core::ptr::null_mut(),
				self.size,
				libc::PROT_NONE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
				-1,
				0,
			)
		};
		assert_ne!(map, libc::MAP_FAILED, "mmap failed");
		self.map = map.cast();
		// SAFETY: the pages between the two guards lie inside the mapping.
		let protected = unsafe {
			libc::mprotect(
				map.cast::<u8>().add(self.page).cast(),
				inner,
				libc::PROT_READ | libc::PROT_WRITE,
			)
		};
		assert_eq!(protected, 0, "mprotect failed");
	}
}

impl Memory for Guarded {
	fn place(&mut self, bytes: &[u8], at_start: bool) -> &mut [u8] {
		if self.page == 0 {
			// SAFETY: sysconf has no preconditions.
			self.page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).expect("a page size");
		}
		let needed = bytes.len().div_ceil(self.page).max(1) * self.page;
		if self.map.is_null() || needed > self.size - 2 * self.page {
			self.map(needed);
		}
		// What the mapping holds between its guards, which may exceed what this buffer needs.
		let inner = self.size - 2 * self.page;
		let offset = if at_start {
			self.page
		} else {
			self.page + inner - bytes.len()
		};
		// SAFETY: `offset..offset + len` lies in the readable and writable pages, and the slice
		// borrows `self`, so `unmap` cannot run while it lives.
		let buf = unsafe { core::slice::from_raw_parts_mut(self.map.add(offset), bytes.len()) };
		buf.copy_from_slice(bytes);
		buf
	}
}

impl Drop for Guarded {
	fn drop(&mut self) {
		self.unmap();
	}
}

thread_local! {
	/// Kept across runs, which libFuzzer makes on this one thread, so the pages are mapped once.
	static MEMORY: RefCell<[Guarded; 3]> = const { RefCell::new([Guarded::new(), Guarded::new(), Guarded::new()]) };
}

fuzz_target!(|data: &[u8]| MEMORY.with_borrow_mut(|memory| kernels(data, memory)));
