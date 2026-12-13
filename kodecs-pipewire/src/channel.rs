// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! A channel for communicating with a thread running a PipeWire [loop](crate::loop_).
//!
//! The channel is split into two types, [`Sender`] and [`Receiver`].
//! It can be created using the [`channel`] function.
//! The returned receiver can then be attached to a pipewire loop, and the sender can be used to send messages to
//! the receiver.
//!
//! # Examples
//! This program will print "Hello" three times before terminating, using two threads:
// ignored because https://gitlab.freedesktop.org/pipewire/pipewire-rs/-/issues/19
//! ```no_run
//! use std::{time::Duration, sync::mpsc, thread};
//! use kodecs_pipewire::main_loop::MainLoopRc;
//!
//! // Our message to the pipewire loop, this tells it to terminate.
//! struct Terminate;
//!
//! fn main() {
//!     let (main_sender, main_receiver) = mpsc::channel();
//!     let (pw_sender, pw_receiver) = kodecs_pipewire::channel::channel().expect("Failed to create channel");
//!
//!     let pw_thread = thread::spawn(move || pw_thread(main_sender, pw_receiver));
//!
//!     // Count up to three "Hello"'s.
//!     let mut n = 0;
//!     while n < 3 {
//!         println!("{}", main_receiver.recv().unwrap());
//!         n += 1;
//!     }
//!
//!     // We printed hello 3 times, terminate the pipewire thread now.
//!     pw_sender.send(Terminate);
//!
//!     pw_thread.join();
//! }
//!
//! // This is the code that will run in the pipewire thread.
//! fn pw_thread(
//!     main_sender: mpsc::Sender<String>,
//!     pw_receiver: kodecs_pipewire::channel::Receiver<Terminate>
//! ) {
//!     let mainloop = MainLoopRc::new(None).expect("Failed to create main loop");
//!
//!     // When we receive a `Terminate` message, quit the main loop.
//!     let _receiver = pw_receiver.attach(mainloop.loop_(), {
//!         let mainloop = mainloop.clone();
//!         move |_| mainloop.quit()
//!     });
//!
//!     // Every 100ms, send `"Hello"` to the main thread.
//!     let timer = mainloop.loop_().add_timer(move |_| {
//!         main_sender.send(String::from("Hello"));
//!     });
//!     timer.update_timer(
//!         Some(Duration::from_millis(1)), // Send the first message immediately
//!         Some(Duration::from_millis(100))
//!     );
//!
//!     mainloop.run();
//! }
//! ```

use std::{
	collections::VecDeque,
	os::unix::prelude::*,
	sync::{Arc, Mutex},
};

use crate::Error;
use crate::loop_::{IoSource, Loop};
use crate::spa;
use crate::spa::support::system::IoFlags;

/// A receiver that has not been attached to a loop.
///
/// Use its [`attach`](`Self::attach`) function to receive messages by attaching it to a loop.
pub struct Receiver<T: 'static> {
	channel: Arc<Channel<T>>,
}

impl<T: 'static> Receiver<T> {
	/// Attach the receiver to a loop with a callback.
	///
	/// The loop invokes the callback for queued messages on its own thread.
	///
	/// # Aborts
	/// Aborts the process if PipeWire cannot register the channel descriptor.
	#[must_use]
	pub fn attach<F>(self, loop_: &Loop, callback: F) -> AttachedReceiver<'_, T>
	where
		F: Fn(T) + 'static,
	{
		let channel = self.channel.clone();
		// The receiver the source drops before keeps the eventfd open.
		let iosource = loop_.add_io(self.channel.wakeup.as_raw_fd(), IoFlags::IN, move |_| {
			// Reset the wakeup before draining, so a send racing the drain signals again.
			channel.reset();
			let messages = std::mem::take(&mut channel.lock().queue);
			// Unlocked, so the callback may send on this channel.
			messages.into_iter().for_each(&callback);
		});

		AttachedReceiver {
			_source: iosource,
			receiver: self,
		}
	}
}

impl<T: 'static> Drop for Receiver<T> {
	fn drop(&mut self) {
		// Drop undelivered messages after unlocking, since their destructors may send.
		let _undelivered = {
			let mut state = self.channel.lock();
			state.closed = true;
			std::mem::take(&mut state.queue)
		};
	}
}

/// A [`Receiver`] that has been attached to a loop.
///
/// Dropping this will cause it to be detached from the loop, so no more messages will be received.
pub struct AttachedReceiver<'l, T>
where
	T: 'static,
{
	// Dropped before the receiver, whose channel owns the fd the source polls.
	_source: IoSource<'l, RawFd>,
	receiver: Receiver<T>,
}

impl<'l, T> AttachedReceiver<'l, T>
where
	T: 'static,
{
	/// Detach the receiver from the loop.
	///
	/// No more messages will be received until you attach it to a loop again.
	#[must_use]
	pub fn deattach(self) -> Receiver<T> {
		self.receiver
	}
}

/// A `Sender` can be used to send messages to its associated [`Receiver`].
///
/// It can be freely cloned, so you can send messages from multiple  places.
pub struct Sender<T> {
	channel: Arc<Channel<T>>,
}

impl<T> Clone for Sender<T> {
	fn clone(&self) -> Self {
		Self {
			channel: self.channel.clone(),
		}
	}
}

impl<T> Sender<T> {
	/// Send a message to the associated receiver.
	///
	/// Locks the queue without waiting for delivery or capacity.
	/// Returns the unsent message once the [`Receiver`] drops.
	pub fn send(&self, t: T) -> Result<(), T> {
		let mut state = self.channel.lock();
		if state.closed {
			return Err(t);
		}
		// Only the first message since the last drain signals; later ones ride its wakeup.
		if state.queue.is_empty() {
			self.channel.signal();
		}
		state.queue.push_back(t);
		Ok(())
	}
}

/// Shared state between the [`Sender`]s and the [`Receiver`].
struct Channel<T> {
	/// A non-blocking eventfd, readable while messages may be waiting.
	wakeup: OwnedFd,
	state: Mutex<State<T>>,
}

struct State<T> {
	/// Queue of any messages waiting to be received.
	queue: VecDeque<T>,
	/// Set once the [`Receiver`] drops, so senders stop queueing messages nobody delivers.
	closed: bool,
}

impl<T> Channel<T> {
	fn lock(&self) -> std::sync::MutexGuard<'_, State<T>> {
		// No code panics while holding the lock, but a poisoned queue is still consistent.
		self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
	}

	/// Make the eventfd readable.
	fn signal(&self) {
		let one = 1u64;
		// SAFETY: writes 8 bytes from a live u64 to an fd this channel owns. The only failure,
		// EAGAIN at a counter near u64::MAX, leaves it readable, which is all a signal needs.
		unsafe { libc::write(self.wakeup.as_raw_fd(), (&raw const one).cast(), size_of::<u64>()) };
	}

	/// Make the eventfd unreadable until the next signal.
	fn reset(&self) {
		let mut count = 0u64;
		// SAFETY: reads 8 bytes into a live u64 from an fd this channel owns. The only failure,
		// EAGAIN on a spurious wakeup, means it was already reset.
		unsafe { libc::read(self.wakeup.as_raw_fd(), (&raw mut count).cast(), size_of::<u64>()) };
	}
}

/// Create a Sender-Receiver pair, where the sender can be used to send messages to the receiver.
///
/// This functions similar to [`std::sync::mpsc`], but with a receiver that can be attached to any
/// [`Loop`](`crate::loop_::Loop`) to have the loop invoke a callback with any new messages.
///
/// This can be used for inter-thread communication without shared state and where [`std::sync::mpsc`] can not be used
/// because the receiving thread is running the pipewire loop.
///
/// # Errors
/// [`Error::SpaError`] with the errno when the process cannot create the eventfd, such as at
/// `RLIMIT_NOFILE`. This touches no libpipewire state, so it is safe to recover from.
pub fn channel<T>() -> Result<(Sender<T>, Receiver<T>), Error>
where
	T: 'static,
{
	// SAFETY: eventfd takes no pointers.
	let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
	if fd < 0 {
		let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
		return Err(spa::utils::result::Error::new(errno).into());
	}
	let channel = Arc::new(Channel {
		// SAFETY: a non-negative eventfd return is a new fd nothing else owns.
		wakeup: unsafe { OwnedFd::from_raw_fd(fd) },
		state: Mutex::new(State {
			queue: VecDeque::new(),
			closed: false,
		}),
	});

	Ok((
		Sender {
			channel: channel.clone(),
		},
		Receiver { channel },
	))
}

#[cfg(test)]
mod test;
