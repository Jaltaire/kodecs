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

	/// A second stream on a held queue would replace the first's buffers; it
	/// must fail instead, and succeed once the first drops.
	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn a_held_queue_refuses_a_second_stream() {
		let device = crate::io::vivid_node();
		let first = stream(&device, Type::VideoCapture);
		let second = Stream::with_buffers(&device, Type::VideoCapture, 4).map(drop);
		assert_eq!(second.unwrap_err().kind(), io::ErrorKind::ResourceBusy);

		let mut first = first.start().map_err(|(err, _)| err).expect("start");
		capture(&mut first);
		drop(first);
		let mut again = stream(&device, Type::VideoCapture)
			.start()
			.map_err(|(err, _)| err)
			.expect("restart");
		capture(&mut again);
	}
}
