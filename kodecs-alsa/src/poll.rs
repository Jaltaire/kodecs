//! Tiny poll ffi
//!
//! A tiny wrapper around libc's poll system call.

use super::error::*;
use bitflags::bitflags;
pub use libc::pollfd;
use std::vec;
use std::vec::Vec;

bitflags! {
	#[repr(transparent)]
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Flags: ::libc::c_short {
		const IN  = ::libc::POLLIN;
		const PRI = ::libc::POLLPRI;
		const OUT = ::libc::POLLOUT;
		const ERR = ::libc::POLLERR;
		const HUP = ::libc::POLLHUP;
		const NVAL = ::libc::POLLNVAL;
	}
}

pub trait Descriptors {
	fn count(&self) -> Result<usize>;
	fn fill(&self, _: &mut [pollfd]) -> Result<usize>;
	/// The events ALSA reports, unknown bits included. Hardware plugins also set `POLLRDNORM` and
	/// `POLLWRNORM`, so test bits with `contains` instead of comparing for equality.
	fn revents(&self, _: &mut [pollfd]) -> Result<Flags>;

	/// Wrapper around count and fill - returns an array of pollfds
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

/// Wait for events, with the timeout in milliseconds.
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
