use std::net::SocketAddr;

use crate::{
	connection::Connection,
	packet::{Packet, ReceivePacketResult},
};

use super::*;

pub use crate::protocol::pending_connection::{AccessControlRequest, AccessControlResponse};

/// Peer address and opaque generation. A caller restarting from the same address gets a
/// session beside the earlier one, so key connections by the whole ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SessionId(pub SocketAddr, pub(super) u64);

/// One event for [`MultiplexListener::handle_input`].
#[derive(Debug, Eq, PartialEq)]
pub enum Input {
	/// Datagram and source or receive error. Both parse and I/O errors are counted and leave the listener running.
	Packet(ReceivePacketResult),
	/// Decision for a pending request, or `None` to close the listener when the decision source ends.
	AccessResponse(Option<(SessionId, AccessControlResponse)>),
	/// The indicated driver action succeeded.
	Success(ResultOf),
	/// The action failed. A failed access request removes the pending session, while failed
	/// installation or delegation can request [`Action::DropConnection`].
	Failure(ResultOf),
	/// The deadline returned by [`MultiplexListener::next_timer`] arrived. Expire idle sessions and check statistics.
	Timer,
}

/// One operation for the listener driver. Use [`NextInputContext`] to report its outcome.
#[derive(Debug, Eq, PartialEq)]
pub enum Action<'a> {
	/// Send the handshake packet to the given destination and report the send result.
	SendPacket((Packet, SocketAddr)),
	/// Submit the access check and report submission separately from the later [`Input::AccessResponse`].
	RequestAccess(SessionId, AccessControlRequest),
	/// Send the refusal, carrying why the caller was rejected. Report success once sent.
	RejectConnection(SessionId, RejectReason, (Packet, SocketAddr)),
	/// Install the connection and best-effort send its reply. Report success once installed.
	OpenConnection(SessionId, Box<(Option<(Packet, SocketAddr)>, Connection)>),
	/// Forward the datagram and source to the installed connection. Report failure if it is gone.
	DelegatePacket(SessionId, (Packet, SocketAddr)),
	/// Remove the connection for this generation and report completion so routing can be retired.
	DropConnection(SessionId),
	/// Read or copy the cumulative counters and report completion.
	UpdateStatistics(&'a ListenerStatistics),
	/// Wait for the next event or timer without reporting a result.
	WaitForInput,
	/// Stop driving the listener. No result is required.
	Close,
}

/// Identifies the operation completed by [`Input::Success`] or [`Input::Failure`].
#[derive(Debug, Eq, PartialEq)]
pub enum ResultOf {
	/// Handshake send to this destination.
	SendPacket(SocketAddr),
	/// Submission of this session's access request.
	RequestAccess(SessionId),
	/// Transmission of this session's refusal.
	RejectConnection(SessionId),
	/// Installation of this connection.
	OpenConnection(SessionId),
	/// Delivery of a packet to this connection.
	DelegatePacket(SessionId),
	/// Removal of this connection.
	DropConnection(SessionId),
	/// Publication of listener statistics.
	UpdateStatistics,
}

/// The information needed to report an action after consuming its payload.
pub struct NextInputContext(Option<ResultOf>);

impl NextInputContext {
	/// Capture the operation and its target before moving values out of the action.
	pub fn for_action(action: &Action) -> Self {
		use Action::*;
		let context = match action {
			SendPacket((_, address)) => Some(ResultOf::SendPacket(*address)),
			RequestAccess(id, _) => Some(ResultOf::RequestAccess(*id)),
			RejectConnection(id, ..) => Some(ResultOf::RejectConnection(*id)),
			OpenConnection(id, _) => Some(ResultOf::OpenConnection(*id)),
			DelegatePacket(id, _) => Some(ResultOf::DelegatePacket(*id)),
			DropConnection(id) => Some(ResultOf::DropConnection(*id)),
			UpdateStatistics(_) => Some(ResultOf::UpdateStatistics),
			WaitForInput | Close => None,
		};
		Self(context)
	}

	/// The input reporting how the action went, or [`Input::Timer`] for an action with nothing
	/// to report: waiting for input or closing.
	pub fn input_from<T, E>(self, result: Result<T, E>) -> Input {
		match (self.0, result) {
			(Some(result_of), Ok(_)) => Input::Success(result_of),
			(Some(result_of), Err(_)) => Input::Failure(result_of),
			(None, _) => Input::Timer,
		}
	}
}
