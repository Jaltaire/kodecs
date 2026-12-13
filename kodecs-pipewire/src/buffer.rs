//! Buffers dequeued from a [stream](crate::stream).

use super::stream::Stream;

use crate::spa::buffer::{Chunk, Data};
use std::cell::Cell;
use std::ptr::NonNull;

thread_local! {
	// Buffers this thread has dequeued and not yet queued back. Streams are !Send, so every
	// call that could unmap one of them runs on this thread and checks this first. Types can't
	// do it: callbacks are `'static`, so they can capture `Rc` handles, or any token that
	// mutators might require, and reach them while a buffer is borrowed.
	static DEQUEUED: Cell<usize> = const { Cell::new(0) };
}

/// Panic if this thread borrows a dequeued [`Buffer`], which `action` could unmap or free.
pub(crate) fn assert_none_dequeued(action: &str) {
	let dequeued = DEQUEUED.get();
	assert!(
		dequeued == 0,
		"cannot {action} while {dequeued} dequeued PipeWire buffer(s) are borrowed"
	);
}

/// A buffer dequeued in a [`process`](crate::stream::ListenerLocalBuilder::process) callback,
/// queued back to its stream when dropped.
///
/// Its planes, chunks, and mapped bytes stay valid for the whole borrow: it cannot leave the
/// callback, a stream dropped in the callback is destroyed after it, and while the buffer lives
/// this thread panics rather than disconnect or mutate a stream, or run a loop. Forgetting it
/// with [`std::mem::forget`] leaves those calls panicking on this thread for good.
pub struct Buffer<'s> {
	buf: NonNull<crate::sys::pw_buffer>,

	/// In Pipewire, buffers are owned by the stream that generated them.
	/// This reference ensures that this rule is respected.
	stream: &'s Stream,
	/// Whether the planes are mapped writable, which only an output stream's are.
	writable: bool,
}

impl Buffer<'_> {
	/// # Safety
	/// `buf` must be NULL or dequeued from `stream` and not queued back, and the returned buffer
	/// must not outlive the callback it was dequeued in. `writable` planes must be mapped writable.
	pub(crate) unsafe fn from_raw(
		buf: *mut crate::sys::pw_buffer,
		stream: &Stream,
		writable: bool,
	) -> Option<Buffer<'_>> {
		let buf = NonNull::new(buf)?;
		DEQUEUED.set(DEQUEUED.get().saturating_add(1));
		Some(Buffer { buf, stream, writable })
	}

	fn spa(&mut self) -> Option<&mut crate::spa::buffer::Buffer> {
		if !self.writable {
			return None;
		}
		let buffer = unsafe { self.buf.as_ref().buffer };
		// SAFETY: libpipewire's buffers stay mapped and dequeued, so exclusively ours, while
		// this borrows them, and keep chunks apart from mappings.
		(!buffer.is_null()).then(|| unsafe { crate::spa::buffer::Buffer::from_raw(buffer) })
	}

	/// The buffer's planes.
	pub fn datas(&self) -> &[Data] {
		let buffer = unsafe { self.buf.as_ref().buffer };
		if buffer.is_null() {
			return &[];
		}
		// SAFETY: as in `spa`, shared for this borrow; the wrapper is transparent.
		unsafe { &*buffer.cast::<crate::spa::buffer::Buffer>() }.datas()
	}

	/// Mutably borrow the mapped bytes of writable plane `index`.
	/// Returns `None` on input or for a missing, unmapped or read-only plane.
	///
	/// Planes can share memory, such as NV12's two planes in one `MemFd`, so only one is
	/// borrowed at a time:
	///
	/// ```compile_fail,E0499
	/// # use kodecs_pipewire::buffer::Buffer;
	/// fn split(buffer: &mut Buffer<'_>) {
	///     let luma = buffer.data_mut(0);
	///     let chroma = buffer.data_mut(1);
	///     drop((luma, chroma));
	/// }
	/// ```
	///
	/// One after another is fine:
	///
	/// ```no_run
	/// # use kodecs_pipewire::buffer::Buffer;
	/// fn clear(buffer: &mut Buffer<'_>) {
	///     for plane in 0..buffer.datas().len() {
	///         if let Some(bytes) = buffer.data_mut(plane) {
	///             bytes.fill(0);
	///         }
	///     }
	/// }
	/// ```
	pub fn data_mut(&mut self, index: usize) -> Option<&mut [u8]> {
		self.spa()?.data_mut(index)
	}

	/// Mutably borrow the chunk of plane `index`, which says where its valid bytes lie, `None` on
	/// an input stream or when the plane has no chunk.
	pub fn chunk_mut(&mut self, index: usize) -> Option<&mut Chunk> {
		self.spa()?.chunk_mut(index)
	}

	/// Suggested playback amount for this cycle, in frames for audio. Zero means no suggestion.
	pub fn requested(&self) -> u64 {
		unsafe { self.buf.as_ref().requested }
	}
}

impl Drop for Buffer<'_> {
	fn drop(&mut self) {
		unsafe {
			self.stream.queue_raw_buffer(self.buf.as_ptr());
		}
		DEQUEUED.set(DEQUEUED.get().saturating_sub(1));
	}
}
