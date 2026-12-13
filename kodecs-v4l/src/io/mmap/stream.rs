use std::time::Duration;
use std::{io, sync::Arc};

use crate::buffer::{Metadata, Type};
use crate::device::{Device, Handle};
use crate::io::mmap::arena::Arena;
use crate::sys::*;
use crate::v4l2;

mod sealed {
	pub trait Sealed {}
}

/// Marker trait for the lifecycle state of a memory-mapped [`Stream`].
///
/// The states enforce V4L2 queue ordering at compile time:
/// - [`Stopped`]: buffers are allocated and held by userspace; call [`Stream::start`] to queue them and start streaming.
/// - [`Streaming`]: buffers are queued with the driver; call [`Stream::next_frame`] to dequeue frames or [`Stream::stop`] to stop streaming.
pub trait StreamState: sealed::Sealed {}

/// A [`Stream`] whose buffers are allocated but not streaming.
pub struct Stopped;

impl sealed::Sealed for Stopped {}
impl StreamState for Stopped {}

/// A [`Stream`] actively capturing frames from the driver.
///
/// Dropping a `Stream<Streaming>` stops the queue with `VIDIOC_STREAMOFF`.
pub struct Streaming {
	/// Present until [`Stream::stop`] succeeds, so drop runs `STREAMOFF` at most once.
	handle: Option<Arc<Handle>>,
	buf_type: Type,
	/// Index of the buffer userspace currently holds from the previous dequeue,
	/// which the next [`Stream::next_frame`] queues back first. `None` before the first
	/// dequeue or after a timed-out dequeue.
	held: Option<usize>,
}

impl Streaming {
	fn disarm(mut self) {
		self.handle = None;
	}
}

impl Drop for Streaming {
	fn drop(&mut self) {
		if let Some(handle) = self.handle.take() {
			// Fails once the device is gone (ENODEV), which stops the queue anyway.
			let _ = streamoff(&handle, self.buf_type);
		}
	}
}

impl sealed::Sealed for Streaming {}
impl StreamState for Streaming {}

fn streamoff(handle: &Handle, buf_type: Type) -> io::Result<()> {
	let mut typ = buf_type as u32;
	// SAFETY: the fd is open while `handle` lives, and STREAMOFF reads one
	// buffer type.
	unsafe {
		v4l2::ioctl(
			handle.fd(),
			v4l2::vidioc::VIDIOC_STREAMOFF,
			&mut typ as *mut _ as *mut std::os::raw::c_void,
		)
	}
}

/// A queue of memory-mapped buffers that the driver fills with frames.
///
/// The stream holds its own [`Handle`], so it may outlive the [`Device`] it was
/// opened on. It owns its buffers: dropping it in either state stops the queue
/// if streaming, unmaps every buffer, and asks the driver to free them.
///
/// Keep at most one stream per queue. A second
/// [`with_buffers`](Stream::with_buffers) on the same queue fails (`EBUSY`) while
/// the first streams or from another open of the node, but otherwise replaces
/// the first stream's buffers: the first then reads stale memory and, when
/// dropped, frees the second's buffers.
///
/// ```compile_fail,E0599
/// # use kodecs_v4l::io::mmap::{Stopped, Stream};
/// fn cannot_read_when_stopped(mut stream: Stream<Stopped>) {
///     let _ = stream.next_frame();
/// }
/// ```
///
/// ```compile_fail,E0599
/// # use kodecs_v4l::io::mmap::{Stream, Streaming};
/// fn cannot_start_when_streaming(stream: Stream<Streaming>) {
///     let _ = stream.start();
/// }
/// ```
pub struct Stream<S: StreamState = Stopped> {
	state: S,
	inner: Box<StreamInner>,
}

struct StreamInner {
	handle: Arc<Handle>,
	arena: Arena,
	buf_type: Type,
	metadata: Metadata,
	timeout: Option<i32>,
}

impl<S: StreamState> Stream<S> {
	/// Sets how long [`Stream<Streaming>::next_frame`](Stream::next_frame) waits for a frame,
	/// saturating at `poll`'s longest wait.
	pub fn set_timeout(&mut self, duration: Duration) {
		self.inner.timeout = Some(i32::try_from(duration.as_millis()).unwrap_or(i32::MAX));
	}

	fn queue(&mut self, index: usize) -> io::Result<()> {
		let mut v4l2_buf = v4l2_buffer {
			index: index as u32,
			..super::buffer_desc(self.inner.buf_type)
		};

		// SAFETY: the fd is open while `inner` lives, and QBUF reads and writes
		// one single-planar `v4l2_buffer`, which holds no pointers to pass.
		unsafe {
			v4l2::ioctl(
				self.inner.handle.fd(),
				v4l2::vidioc::VIDIOC_QBUF,
				&mut v4l2_buf as *mut _ as *mut std::os::raw::c_void,
			)?;
		}

		Ok(())
	}
}

impl Stream<Stopped> {
	/// Asks the driver for `buf_count` buffers of `buf_type` and maps each one.
	///
	/// The driver may grant more or fewer than `buf_count`; none at all fails
	/// with [`io::ErrorKind::InvalidInput`]. `buf_type` must be a single-planar
	/// [`Type`]: a multi-planar one fails, as no plane array is passed.
	pub fn with_buffers(dev: &Device, buf_type: Type, buf_count: u32) -> io::Result<Self> {
		let mut arena = Arena::new(dev.handle(), buf_type);
		if arena.allocate(buf_count)? == 0 {
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				"the driver granted no buffers",
			));
		}

		Ok(Stream {
			state: Stopped,
			inner: Box::new(StreamInner {
				handle: dev.handle(),
				arena,
				buf_type,
				metadata: Metadata::default(),
				timeout: None,
			}),
		})
	}

	/// Queues every allocated buffer and starts streaming (`VIDIOC_STREAMON`).
	///
	/// A start that fails partway calls `VIDIOC_STREAMOFF` to reclaim what it
	/// queued and hands the [`Stopped`] stream back with the error so callers
	/// can retry cleanly.
	pub fn start(mut self) -> Result<Stream<Streaming>, (io::Error, Self)> {
		let started = (0..self.inner.arena.len())
			.try_for_each(|index| self.queue(index))
			.and_then(|()| {
				let mut typ = self.inner.buf_type as u32;
				// SAFETY: the fd is open while `inner` lives, and STREAMON reads
				// one buffer type.
				unsafe {
					v4l2::ioctl(
						self.inner.handle.fd(),
						v4l2::vidioc::VIDIOC_STREAMON,
						&mut typ as *mut _ as *mut std::os::raw::c_void,
					)
				}
			});
		if let Err(err) = started {
			// The start's error is the one the caller needs; STREAMOFF reclaims any
			// buffers queued before the failure even on a queue that never streamed.
			let _ = streamoff(&self.inner.handle, self.inner.buf_type);
			return Err((err, self));
		}

		let handle = Arc::clone(&self.inner.handle);
		let buf_type = self.inner.buf_type;
		Ok(Stream {
			state: Streaming {
				handle: Some(handle),
				buf_type,
				held: None,
			},
			inner: self.inner,
		})
	}
}

impl Stream<Streaming> {
	/// Stops streaming (`VIDIOC_STREAMOFF`), returning the [`Stopped`] stream
	/// with its allocated buffers intact.
	pub fn stop(self) -> Result<Stream<Stopped>, (io::Error, Self)> {
		if let Err(err) = streamoff(&self.inner.handle, self.inner.buf_type) {
			return Err((err, self));
		}
		let Self { state, inner } = self;
		state.disarm();
		Ok(Stream { state: Stopped, inner })
	}

	/// Waits for the next frame, first handing the previous frame's buffer
	/// back to the driver.
	///
	/// The returned slice is the whole mapped buffer; its first
	/// [`bytesused`](Metadata::bytesused) bytes hold the frame. It borrows the
	/// stream, so it lives only until the next call, when the driver may
	/// overwrite it: copy out what you keep.
	///
	/// The wait lasts as long as [`set_timeout`](Stream::set_timeout) allows,
	/// forever by default; one that runs out fails with
	/// [`io::ErrorKind::TimedOut`] and can be retried.
	///
	/// An [`io::ErrorKind::InvalidData`] error means the driver dequeued a
	/// buffer index it never granted; that buffer leaves rotation, so restart
	/// the stream.
	pub fn next_frame(&mut self) -> io::Result<(&[u8], &Metadata)> {
		if let Some(index) = self.state.held {
			// After a timed-out dequeue the driver already holds every buffer, and
			// queueing one twice fails with EINVAL.
			self.queue(index)?;
			self.state.held = None;
		}

		let mut v4l2_buf = super::buffer_desc(self.inner.buf_type);

		if self.inner.handle.poll(libc::POLLIN, self.inner.timeout.unwrap_or(-1))? == 0 {
			return Err(io::Error::new(io::ErrorKind::TimedOut, "VIDIOC_DQBUF"));
		}

		// SAFETY: as for QBUF, and DQBUF writes the dequeued buffer's fields back.
		unsafe {
			v4l2::ioctl(
				self.inner.handle.fd(),
				v4l2::vidioc::VIDIOC_DQBUF,
				&mut v4l2_buf as *mut _ as *mut std::os::raw::c_void,
			)?;
		}
		let inner = &mut *self.inner;
		// Checked before holding it, so a bad index is never queued back.
		let buf = inner.arena.get(v4l2_buf.index)?;
		self.state.held = Some(v4l2_buf.index as usize);

		inner.metadata = Metadata {
			bytesused: v4l2_buf.bytesused,
			flags: v4l2_buf.flags.into(),
			field: v4l2_buf.field,
			timestamp: crate::Timestamp {
				sec: v4l2_buf.timestamp.tv_sec,
				usec: v4l2_buf.timestamp.tv_usec as libc::time_t,
			},
			sequence: v4l2_buf.sequence,
		};

		Ok((buf, &inner.metadata))
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::*;

	/// Against the kernel's `vivid` virtual driver, which nightly loads with
	/// `modprobe vivid`; run with `just v4l2`.
	mod vivid {
		use super::*;

		const FRAMES: usize = 8;

		fn stream(device: &Device, buf_type: Type) -> Stream<Stopped> {
			let mut stream = Stream::with_buffers(device, buf_type, 4).expect("allocate buffers");
			stream.set_timeout(Duration::from_secs(2));
			stream
		}

		fn capture(stream: &mut Stream<Streaming>) {
			for _ in 0..FRAMES {
				let (buf, meta) = stream.next_frame().expect("capture a frame");
				assert!(meta.bytesused > 0 && buf.len() >= meta.bytesused as usize);
			}
		}

		#[test]
		#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
		fn capture_streams_however_it_starts() {
			let device = crate::io::vivid_node();
			let mut stream = stream(&device, Type::VideoCapture)
				.start()
				.map_err(|(err, _)| err)
				.expect("start");
			capture(&mut stream);
			let stopped = stream.stop().map_err(|(err, _)| err).expect("stop");
			let mut stream = stopped.start().map_err(|(err, _)| err).expect("restart");
			capture(&mut stream);
		}

		/// A wait shorter than a frame makes most dequeues fail; a retry must
		/// neither queue a buffer twice (EINVAL) nor lose one.
		#[test]
		#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
		fn capture_retries_a_timed_out_dequeue() {
			let device = crate::io::vivid_node();
			let mut stream = stream(&device, Type::VideoCapture)
				.start()
				.map_err(|(err, _)| err)
				.expect("start");
			stream.set_timeout(Duration::from_millis(1));
			let (mut frames, mut timeouts) = (0, 0);
			while frames < FRAMES {
				match stream.next_frame() {
					Ok(_) => frames += 1,
					Err(err) if err.kind() == io::ErrorKind::TimedOut => timeouts += 1,
					Err(err) => panic!("after {frames} frames and {timeouts} timeouts: {err}"),
				}
			}
			assert!(timeouts > 0, "no dequeue timed out, so no retry was exercised");
		}
	}
}
