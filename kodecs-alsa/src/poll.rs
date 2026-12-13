//! Tiny poll ffi
//!
//! A tiny wrapper around libc's poll system call.

use super::error::*;
use bitflags::bitflags;
pub use libc::pollfd;
use std::vec;
use std::vec::Vec;

bitflags! {
	/// `poll(2)` event bits.
	#[repr(transparent)]
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Flags: ::libc::c_short {
		/// `POLLIN`: data can be read.
		const IN  = ::libc::POLLIN;
		/// `POLLPRI`: urgent data can be read.
		const PRI = ::libc::POLLPRI;
		/// `POLLOUT`: data can be written.
		const OUT = ::libc::POLLOUT;
		/// `POLLERR`: an error occurred, such as an xrun.
		const ERR = ::libc::POLLERR;
		/// `POLLHUP`: the device hung up.
		const HUP = ::libc::POLLHUP;
		/// `POLLNVAL`: the descriptor is not open.
		const NVAL = ::libc::POLLNVAL;
	}
}

/// A handle that exposes file descriptors to wait on with [`poll`] or an event loop.
///
/// The descriptor events are not the stream's readiness: after a wakeup, pass the descriptors to
/// [`Descriptors::revents`] to translate them.
pub trait Descriptors {
	/// The number of descriptors [`Descriptors::fill`] writes.
	fn count(&self) -> Result<usize>;
	/// Write up to `fds.len()` descriptors with their requested events, returning how many it wrote.
	fn fill(&self, fds: &mut [pollfd]) -> Result<usize>;
	/// Translate the `revents` of descriptors that [`poll`] returned into the handle's readiness.
	///
	/// The result keeps unknown bits. Hardware plugins also set `POLLRDNORM` and `POLLWRNORM`, so
	/// test bits with `contains` instead of comparing for equality.
	fn revents(&self, fds: &mut [pollfd]) -> Result<Flags>;

	/// Allocate and fill all [`Descriptors::count`] descriptors.
	fn get(&self) -> Result<Vec<pollfd>> {
		let mut v = vec![
			pollfd {
				fd: 0,
				events: 0,
				revents: 0
			};
			self.count()?
		];
		if self.fill(&mut v)? != v.len() {
			Err(Error::unsupported("did not fill the poll descriptors array"))
		} else {
			Ok(v)
		}
	}
}

/// Block until a descriptor has events, returning how many have nonzero `revents`.
///
/// `timeout` is in milliseconds: `0` returns immediately and a negative value waits forever.
/// Zero means the timeout elapsed.
pub fn poll(fds: &mut [pollfd], timeout: i32) -> Result<usize> {
	let r = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
	if r < 0 {
		Err(Error::new(
			"poll",
			std::io::Error::last_os_error().raw_os_error().unwrap(),
		))
	} else {
		Ok(r as usize)
	}
}
