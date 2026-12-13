// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! SPA results and errors.

use std::fmt;

/// A result returned by a SPA method, usually to be converted to
/// a Rust result using [`SpaResult::into_result`] or [`SpaResult::into_async_result`].
#[derive(Debug, Eq, PartialEq)]
pub struct SpaResult(i32);

/// An asynchronous sequence number returned by a SPA component.
///
/// Use [`AsyncSeq::seq`] to retrieve the actual sequence number.
///
/// Two values are equal when their sequence numbers are, whether or not both carry the
/// `SPA_ASYNC_BIT` bit: a peer's value may omit it.
#[derive(Copy, Clone)]
pub struct AsyncSeq(i32);

impl PartialEq for AsyncSeq {
	fn eq(&self, other: &Self) -> bool {
		self.seq() == other.seq()
	}
}

impl Eq for AsyncSeq {}

/// A successful result from a SPA method.
#[derive(Debug, Eq, PartialEq)]
pub enum SpaSuccess {
	/// Synchronous success
	Sync(i32),
	/// Asynchronous success
	Async(AsyncSeq),
}

// Both fit in an `i32`, which is how C compares them.
const ASYNC_SEQ_MASK: i32 = crate::spa::sys::SPA_ASYNC_SEQ_MASK as i32;
const ASYNC_BIT: i32 = crate::spa::sys::SPA_ASYNC_BIT as i32;

fn async_seq(res: i32) -> i32 {
	res & ASYNC_SEQ_MASK
}

fn is_async(val: i32) -> bool {
	(val & crate::spa::sys::SPA_ASYNC_MASK) == ASYNC_BIT
}

impl AsyncSeq {
	/// The sequence number
	pub fn seq(&self) -> i32 {
		async_seq(self.0)
	}

	/// The raw value: the sequence number with the `SPA_ASYNC_BIT` bit set, unless built by
	/// [`AsyncSeq::from_raw`] from a value without it
	pub fn raw(&self) -> i32 {
		self.0
	}

	/// Create a new [`AsyncSeq`] from a sequence number
	pub fn from_seq(seq: i32) -> Self {
		let res = ASYNC_BIT | async_seq(seq);

		Self(res)
	}

	/// Create a new [`AsyncSeq`] from a raw value, such as a sequence number the daemon sent.
	///
	/// The value is taken as-is; it is not checked for the `SPA_ASYNC_BIT` bit, because a peer may omit it.
	pub fn from_raw(val: i32) -> Self {
		Self(val)
	}
}

impl fmt::Debug for AsyncSeq {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "AsyncSeq seq: {} raw: {}", self.seq(), self.raw())
	}
}

impl SpaResult {
	/// Create a new [`SpaResult`] from an `i32` returned by C SPA method.
	pub fn from_c(res: i32) -> Self {
		Self(res)
	}

	/// Pending return for async operation identified with sequence number `seq`.
	pub fn new_return_async(seq: i32) -> Self {
		let seq = AsyncSeq::from_seq(seq);
		Self::from_c(seq.raw())
	}

	fn is_async(&self) -> bool {
		is_async(self.0)
	}

	/// Convert a [`SpaResult`] into a [`Result`]
	pub fn into_result(self) -> Result<SpaSuccess, Error> {
		if self.0 < 0 {
			Err(Error::new(self.0.saturating_neg()))
		} else if self.is_async() {
			Ok(SpaSuccess::Async(AsyncSeq::from_raw(self.0)))
		} else {
			Ok(SpaSuccess::Sync(self.0))
		}
	}

	/// Convert a [`SpaResult`] into either an [`AsyncSeq`] or an [`Error`].
	///
	/// # Panics
	///
	/// This method will panic if the result is a synchronous success.
	pub fn into_async_result(self) -> Result<AsyncSeq, Error> {
		let res = self.into_result()?;

		match res {
			SpaSuccess::Async(res) => Ok(res),
			#[expect(clippy::panic, reason = "documented caller contract")]
			SpaSuccess::Sync(_) => panic!("result is synchronous success"),
		}
	}

	/// Convert a [`SpaResult`] into either a synchronous success or an [`Error`].
	///
	/// # Panics
	///
	/// This method will panic if the result is an asynchronous success.
	pub fn into_sync_result(self) -> Result<i32, Error> {
		let res = self.into_result()?;

		match res {
			SpaSuccess::Sync(res) => Ok(res),
			#[expect(clippy::panic, reason = "documented caller contract")]
			SpaSuccess::Async(_) => panic!("result is an asynchronous success"),
		}
	}
}

/// Error returned from a SPA method.
#[derive(Debug, Eq, PartialEq)]
pub struct Error(i32);

impl Error {
	pub(crate) fn new(e: i32) -> Self {
		assert!(e > 0);

		Self(e)
	}

	/// The positive errno, such as `libc::EINVAL`.
	pub fn raw_os_error(&self) -> i32 {
		self.0
	}
}

impl From<Error> for std::io::Error {
	fn from(value: Error) -> Self {
		Self::from_raw_os_error(value.0)
	}
}

impl std::error::Error for Error {}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		std::io::Error::from_raw_os_error(self.0).fmt(f)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn errno() {
		let error = SpaResult::from_c(-libc::ENOENT).into_result().unwrap_err();
		assert_eq!(error.raw_os_error(), libc::ENOENT);
		let io: std::io::Error = error.into();
		assert_eq!(io.kind(), std::io::ErrorKind::NotFound);
		assert_eq!(io.raw_os_error(), Some(libc::ENOENT));
	}

	/// A `done` event's sequence number comes from the daemon, which may omit `SPA_ASYNC_BIT`.
	#[test]
	fn daemon_sequence_without_async_bit() {
		let seq = AsyncSeq::from_raw(7);
		assert_eq!(seq.raw(), 7);
		assert_eq!(seq.seq(), 7);
		assert_eq!(seq, AsyncSeq::from_seq(7));
	}
}
