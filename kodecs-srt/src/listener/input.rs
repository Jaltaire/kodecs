use std::net::SocketAddr;

use crate::{
	connection::Connection,
	packet::{Packet, ReceivePacketResult},
};

use super::*;

pub use crate::protocol::pending_connection::{AccessControlRequest, AccessControlResponse};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SessionId(pub SocketAddr, pub(super) u64);

#[derive(Debug, Eq, PartialEq)]
pub enum Input {
	Packet(ReceivePacketResult),
	AccessResponse(Option<(SessionId, AccessControlResponse)>),
	Success(ResultOf),
	Failure(ResultOf),
	Timer,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Action<'a> {
	SendPacket((Packet, SocketAddr)),
	RequestAccess(SessionId, AccessControlRequest),
	/// Send the refusal, carrying why the caller was rejected. Report success once sent.
	RejectConnection(SessionId, RejectReason, (Packet, SocketAddr)),
	/// Install the connection and best-effort send its reply. Report success once installed.
	OpenConnection(SessionId, Box<(Option<(Packet, SocketAddr)>, Connection)>),
	DelegatePacket(SessionId, (Packet, SocketAddr)),
	DropConnection(SessionId),
	UpdateStatistics(&'a ListenerStatistics),
	WaitForInput,
	Close,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ResultOf {
	SendPacket(SocketAddr),
	RequestAccess(SessionId),
	RejectConnection(SessionId),
	OpenConnection(SessionId),
	DelegatePacket(SessionId),
	DropConnection(SessionId),
	UpdateStatistics,
}

pub struct NextInputContext(Option<ResultOf>);

impl NextInputContext {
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
