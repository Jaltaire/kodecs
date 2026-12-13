use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::thread::JoinHandleExt;

use super::*;

/// A spawned child must not inherit the device.
#[test]
fn devices_close_on_exec() {
	// Opening touches no V4L2 ioctl, so any node stands in for a camera.
	let device = Device::with_path("/dev/null").expect("open /dev/null");
	let flags = unsafe { libc::fcntl(device.handle().fd(), libc::F_GETFD) };
	assert!(flags >= 0, "F_GETFD: {}", io::Error::last_os_error());
	assert_ne!(flags & libc::FD_CLOEXEC, 0);
}

/// Signals that keep arriving must not stretch a finite wait past its
/// timeout, which a restart with the full timeout would.
#[test]
fn an_interrupted_wait_ends_as_a_timeout() {
	extern "C" fn ignore(_: libc::c_int) {}
	let prior = unsafe { libc::signal(libc::SIGUSR1, ignore as *const () as libc::sighandler_t) };
	assert_ne!(prior, libc::SIG_ERR);

	let mut fds = [0; 2];
	assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
	// An empty pipe never becomes readable while its write end stays open.
	let (read, _write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
	let handle = Handle::new(read);

	let waiter = std::thread::spawn(move || handle.poll(libc::POLLIN, 60_000));
	// std's `RawPthread` is an integer even where libc's `pthread_t` is a
	// pointer (musl).
	let thread = waiter.as_pthread_t() as usize as libc::pthread_t;

	for _ in 0..1_000_000 {
		if waiter.is_finished() {
			break;
		}
		unsafe { libc::pthread_kill(thread, libc::SIGUSR1) };
		std::thread::yield_now();
	}
	assert!(waiter.is_finished(), "the wait outlived a million signals");
	// Joined, the thread holds no pending SIGUSR1 that the prior handler,
	// by default terminating the process, could still receive.
	let polled = waiter.join().unwrap();
	unsafe { libc::signal(libc::SIGUSR1, prior) };
	assert_eq!(polled.unwrap(), 0);
}

/// Each queue admits one claim at a time, independently of the others, and
/// dropping it frees the queue again.
#[test]
fn a_queue_admits_one_claim_at_a_time() {
	use crate::buffer::Type;

	let device = Device::with_path("/dev/null").expect("open /dev/null");
	let capture = device.handle.claim(Type::VideoCapture).expect("claim capture");
	let busy = device.handle.claim(Type::VideoCapture).map(drop);
	assert_eq!(busy.unwrap_err().kind(), io::ErrorKind::ResourceBusy);
	// The highest type, so a shift past the mask's width would show here.
	let meta = device.handle.claim(Type::MetaOutput).expect("claim another queue");

	drop(capture);
	device.handle.claim(Type::VideoCapture).expect("reclaim after drop");
	drop(meta);
}
