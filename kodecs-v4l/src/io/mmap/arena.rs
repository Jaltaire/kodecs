use std::{io, mem, ptr::NonNull, slice, sync::Arc};

use crate::buffer;
use crate::device::{Claim, Handle};
use crate::memory::Memory;
use crate::sys::*;
use crate::v4l2;

/// One buffer mapped into this process, unmapped when dropped.
pub(crate) struct Mapping {
	ptr: NonNull<u8>,
	len: usize,
}

// SAFETY: a mapping is plain memory this value alone owns, like a `Box<[u8]>`.
unsafe impl Send for Mapping {}
// SAFETY: shared access only hands out `&[u8]`.
unsafe impl Sync for Mapping {}

impl Mapping {
	/// Takes ownership of `len` bytes mapped at `ptr`.
	///
	/// # Safety
	///
	/// `ptr` must start a readable and writable mapping of `len` bytes that
	/// nothing else uses or unmaps.
	unsafe fn new(ptr: NonNull<u8>, len: usize) -> Self {
		Self { ptr, len }
	}

	pub(crate) fn as_slice(&self) -> &[u8] {
		// SAFETY: `new`'s contract, and `&self` excludes a live `&mut`.
		unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
	}
}

impl Drop for Mapping {
	fn drop(&mut self) {
		// munmap fails only on an address range that is not a mapping, which
		// `new`'s contract rules out; there is nothing to do about it here.
		let _ = unsafe { v4l2::munmap(self.ptr.as_ptr().cast(), self.len) };
	}
}

/// The buffers of one queue, mapped into this process.
///
/// Dropping it unmaps every buffer, asks the driver to free them, then
/// releases its claim on the queue.
pub(crate) struct Arena {
	/// Fields drop after `Drop::drop`, so the queue stays claimed until its
	/// buffers are freed.
	claim: Claim,
	bufs: Vec<Mapping>,
	buf_type: buffer::Type,
	/// Whether the driver holds buffers that a zero-count REQBUFS frees.
	requested: bool,
}

impl Arena {
	/// Claims the `buf_type` queue of `handle`, failing with
	/// [`io::ErrorKind::ResourceBusy`] while another arena holds it.
	pub(crate) fn new(handle: &Arc<Handle>, buf_type: buffer::Type) -> io::Result<Self> {
		Ok(Arena {
			claim: handle.claim(buf_type)?,
			bufs: Vec::new(),
			buf_type,
			requested: false,
		})
	}

	/// The number of mapped buffers.
	pub(crate) fn len(&self) -> usize {
		self.bufs.len()
	}

	/// The buffer at a driver-reported `index`, which fails with
	/// [`io::ErrorKind::InvalidData`] when no such buffer is mapped.
	pub(crate) fn get(&self, index: u32) -> io::Result<&[u8]> {
		usize::try_from(index)
			.ok()
			.and_then(|index| self.bufs.get(index))
			.map(Mapping::as_slice)
			.ok_or_else(|| {
				io::Error::new(
					io::ErrorKind::InvalidData,
					format!("the driver returned buffer {index} of {}", self.bufs.len()),
				)
			})
	}

	fn requestbuffers_desc(&self) -> v4l2_requestbuffers {
		v4l2_requestbuffers {
			type_: self.buf_type as u32,
			memory: Memory::Mmap as u32,
			// SAFETY: `v4l2_requestbuffers` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		}
	}

	/// Asks the driver for `count` buffers and maps each one, returning how
	/// many it granted. A failure partway leaves what it mapped for drop to undo.
	pub(crate) fn allocate(&mut self, count: u32) -> io::Result<u32> {
		let mut v4l2_reqbufs = v4l2_requestbuffers {
			count,
			..self.requestbuffers_desc()
		};
		// SAFETY: the fd is open while `handle` lives, and REQBUFS reads and
		// writes one `v4l2_requestbuffers`.
		unsafe {
			v4l2::ioctl(
				self.claim.handle().fd(),
				v4l2::vidioc::VIDIOC_REQBUFS,
				&mut v4l2_reqbufs as *mut _ as *mut std::os::raw::c_void,
			)?;
		}
		self.requested = true;

		for index in 0..v4l2_reqbufs.count {
			let mut v4l2_buf = v4l2_buffer {
				index,
				..super::buffer_desc(self.buf_type)
			};
			// SAFETY: QUERYBUF reads and writes one single-planar `v4l2_buffer`,
			// which holds no pointers. The mapping asks the kernel for a fresh
			// address (null `start`), so it replaces no memory, and `Mapping`
			// takes sole ownership of it below.
			unsafe {
				v4l2::ioctl(
					self.claim.handle().fd(),
					v4l2::vidioc::VIDIOC_QUERYBUF,
					&mut v4l2_buf as *mut _ as *mut std::os::raw::c_void,
				)?;

				let len = v4l2_buf.length as usize;
				let ptr = v4l2::mmap(
					std::ptr::null_mut(),
					len,
					libc::PROT_READ | libc::PROT_WRITE,
					libc::MAP_SHARED,
					self.claim.handle().fd(),
					mmap_offset(v4l2_buf.m.offset)?,
				)?;
				let ptr = NonNull::new(ptr.cast()).ok_or_else(|| io::Error::other("mmap returned null"))?;
				// SAFETY: a fresh MAP_SHARED read/write mapping of `len` bytes.
				self.bufs.push(Mapping::new(ptr, len));
			}
		}

		Ok(v4l2_reqbufs.count)
	}
}

/// Converts a driver's mmap cookie to `off_t`, which is 32-bit and signed on
/// 32-bit targets, where a cookie with the top bit set would wrap negative.
fn mmap_offset(offset: u32) -> io::Result<libc::off_t> {
	// Widening first keeps the conversion fallible only where `off_t` is narrow.
	libc::off_t::try_from(u64::from(offset)).map_err(|_| {
		io::Error::new(
			io::ErrorKind::InvalidData,
			format!("the driver's mmap offset {offset:#x} overflows off_t"),
		)
	})
}

impl Drop for Arena {
	fn drop(&mut self) {
		// The driver frees a buffer only once nothing maps it.
		self.bufs.clear();

		if !self.requested {
			return;
		}

		let mut v4l2_reqbufs = v4l2_requestbuffers {
			count: 0,
			..self.requestbuffers_desc()
		};
		// Fails once the device is gone (ENODEV), and then the kernel frees the
		// buffers itself when the last fd closes.
		// SAFETY: as in `allocate`.
		let _ = unsafe {
			v4l2::ioctl(
				self.claim.handle().fd(),
				v4l2::vidioc::VIDIOC_REQBUFS,
				&mut v4l2_reqbufs as *mut _ as *mut std::os::raw::c_void,
			)
		};
	}
}

#[cfg(test)]
mod test;
