use std::time::Duration;

use crate::Instant;

use tracing::info;

use crate::settings::SocketId;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
enum LinkStatus {
	Open,
	Drain(Instant),
	Closed,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
enum SenderStatus {
	Open(Duration),
	Shutdown(Instant),
	Drain(Instant),
	Closed,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
enum ReceiverStatus {
	Open(Duration),
	Drain(Instant),
	Closed,
}

#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub(crate) struct ConnectionStatus {
	connection: LinkStatus,
	sender: SenderStatus,
	receiver: ReceiverStatus,
}

impl ConnectionStatus {
	#[cfg(test)]
	pub(crate) fn new(flush_timeout: Duration) -> Self {
		Self::with_timeouts(flush_timeout, flush_timeout)
	}

	pub(super) fn with_timeouts(flush_timeout: Duration, receive_timeout: Duration) -> Self {
		Self {
			connection: LinkStatus::Open,
			receiver: ReceiverStatus::Open(receive_timeout),
			sender: SenderStatus::Open(flush_timeout),
		}
	}

	pub(crate) fn is_open(&self) -> bool {
		!self.is_closed()
	}

	pub(crate) fn is_closed(&self) -> bool {
		matches!(self.connection, LinkStatus::Closed)
	}

	/// The deadline for flushing what the sender holds, once the data stream ended.
	pub(crate) fn sender_deadline(&self) -> Option<Instant> {
		match self.sender {
			SenderStatus::Shutdown(deadline) | SenderStatus::Drain(deadline) => Some(deadline),
			SenderStatus::Open(_) | SenderStatus::Closed => None,
		}
	}

	/// When [`check_sender_shutdown`](Self::check_sender_shutdown) or
	/// [`check_receive_close_timeout`](Self::check_receive_close_timeout) next changes anything,
	/// given what each waits for.
	pub(crate) fn next_check(
		&self,
		now: Instant,
		send_buffer_flushed: bool,
		receive_buffer_drained: bool,
		output_empty: bool,
	) -> Option<Instant> {
		let sender = match self.sender {
			SenderStatus::Shutdown(_) | SenderStatus::Drain(_) if send_buffer_flushed && output_empty => Some(now),
			SenderStatus::Shutdown(deadline) | SenderStatus::Drain(deadline) => Some(deadline),
			SenderStatus::Closed
				if matches!(self.connection, LinkStatus::Open) && receive_buffer_drained && output_empty =>
			{
				Some(now)
			}
			SenderStatus::Open(_) | SenderStatus::Closed => None,
		};
		let receiver = match self.receiver {
			ReceiverStatus::Drain(_) if receive_buffer_drained => Some(now),
			ReceiverStatus::Drain(deadline) => Some(deadline),
			ReceiverStatus::Open(_) | ReceiverStatus::Closed => None,
		};
		[sender, receiver].into_iter().flatten().min()
	}

	pub(crate) fn on_data_stream_closed(&mut self, now: Instant) {
		if let SenderStatus::Open(timeout) = self.sender {
			info!("data stream closed, sender is in shutdown");
			self.sender = SenderStatus::Shutdown(now.saturating_add(timeout));
		}
	}

	pub(crate) fn on_socket_closed(&mut self, now: Instant) {
		if let ReceiverStatus::Open(timeout) = self.receiver {
			info!("socket closed, receiver is draining");
			self.receiver = ReceiverStatus::Drain(now.saturating_add(timeout));
		}
	}

	/// Stop network I/O while media already owned by the receiver drains.
	pub(crate) fn peer_idle(&mut self, now: Instant) {
		self.on_socket_closed(now);
		self.sender = SenderStatus::Closed;
		self.connection = match self.receiver {
			ReceiverStatus::Open(_) => LinkStatus::Open,
			ReceiverStatus::Drain(deadline) => LinkStatus::Drain(deadline),
			ReceiverStatus::Closed => LinkStatus::Closed,
		};
	}

	pub(crate) fn local_drain_deadline(&self) -> Option<Instant> {
		match self.connection {
			LinkStatus::Drain(deadline) => Some(deadline),
			LinkStatus::Open | LinkStatus::Closed => None,
		}
	}

	pub(crate) fn close(&mut self) {
		self.connection = LinkStatus::Closed;
		self.sender = SenderStatus::Closed;
		self.receiver = ReceiverStatus::Closed;
	}

	pub(crate) fn handle_shutdown_packet(&mut self, now: Instant, log_sockid: SocketId) {
		if let ReceiverStatus::Open(timeout) = self.receiver {
			info!(socket_id = ?log_sockid, ?timeout, "received shutdown packet, draining");
			self.receiver = ReceiverStatus::Drain(now.saturating_add(timeout));
		}
	}

	/// Moves the sender through shutdown, and closes the connection once it is closed and the
	/// receiver released what it holds. A peer stops on our SHUTDOWN, so no ACK2 is awaited.
	pub(crate) fn check_sender_shutdown(
		&mut self,
		now: Instant,
		send_buffer_flushed: bool,
		receive_buffer_drained: bool,
		output_empty: bool,
	) -> bool {
		let result = match self.sender {
			SenderStatus::Shutdown(timeout) if send_buffer_flushed && output_empty || now >= timeout => {
				info!("sender Shutdown -> Drain");
				self.sender = SenderStatus::Drain(timeout);
				true
			}
			SenderStatus::Drain(timeout) if send_buffer_flushed && output_empty || now >= timeout => {
				info!("sender Drain -> Closed");
				self.sender = SenderStatus::Closed;
				false
			}
			_ => false,
		};
		if matches!(self.sender, SenderStatus::Closed) && receive_buffer_drained && output_empty {
			info!("sender closed and receiver drained, socket is closed");
			self.connection = LinkStatus::Closed;
		}
		result
	}

	/// Close a draining receiver once it releases what it holds, or at its deadline. Only the
	/// application is left to wait for, so this needs no ACK2.
	pub(crate) fn check_receive_close_timeout(
		&mut self,
		now: Instant,
		receive_buffer_drained: bool,
		log_sockid: SocketId,
	) -> bool {
		match self.receiver {
			ReceiverStatus::Drain(_) if receive_buffer_drained => {
				self.receiver = ReceiverStatus::Closed;
				self.connection = LinkStatus::Closed;
				info!(socket_id = ?log_sockid, "receiver closed and flushed, connection is closed");
				false
			}
			ReceiverStatus::Drain(timeout) if now >= timeout => {
				self.receiver = ReceiverStatus::Closed;
				self.connection = LinkStatus::Closed;
				info!(
					socket_id = ?log_sockid,
					late = ?(now - timeout),
					"receiver timed out flushing, connection is closed"
				);
				true
			}
			_ => false,
		}
	}
}

#[cfg(test)]
mod model;

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn open_close() {
		let timeout = Duration::from_secs(10);
		let mut status = ConnectionStatus::new(timeout);

		assert!(status.is_open());
		assert!(!status.is_closed());

		let now = Instant::ZERO;
		status.on_socket_closed(now);

		assert!(status.is_open());
		assert!(!status.is_closed());
	}
}
