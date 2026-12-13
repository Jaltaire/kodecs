use std::mem;
use std::net::SocketAddr;

use crate::Instant;

use crate::{
	packet::Packet,
	protocol::pending_connection::listen::{
		AccessControlOutcome, AccessControlWait, ConclusionWait, Listen, ListenPacketOutcome,
	},
};

use super::*;

#[derive(Debug)]
#[expect(
	clippy::large_enum_variant,
	reason = "short-lived and one per connection, so boxing buys nothing"
)]
pub(super) enum SessionState {
	ConclusionWait(Listen<ConclusionWait>),
	AccessControlWait(Listen<AccessControlWait>),
	Rejecting(RejectReason, (Packet, SocketAddr)),
	Dropping,
	Opening,
	Open,
}

impl SessionState {
	pub(super) fn is_pending(&self) -> bool {
		matches!(self, Self::ConclusionWait(_) | Self::AccessControlWait(_))
	}

	/// Whether its caller is remembered once it ends: it answered the caller, so a late copy
	/// of the conclusion must not open it again. One that never answered can start over.
	pub(super) fn retires(&self) -> bool {
		matches!(self, Self::Open | Self::Rejecting(..))
	}

	pub(super) fn handle_packet(
		&mut self,
		now: Instant,
		session_id: SessionId,
		packet: (Packet, SocketAddr),
	) -> Action<'static> {
		use SessionState::*;
		match mem::replace(self, Dropping) {
			ConclusionWait(listen) => match listen.handle_packet(now, packet) {
				ListenPacketOutcome::SendPacket(listen, p) => {
					*self = ConclusionWait(listen);
					Action::SendPacket(p)
				}
				ListenPacketOutcome::RequestAccess(listen, r) => {
					*self = AccessControlWait(listen);
					Action::RequestAccess(session_id, r)
				}
				ListenPacketOutcome::Reject(p, r) => {
					let reason = r.reason();
					*self = Rejecting(reason, p.clone());
					Action::RejectConnection(session_id, reason, p)
				}
				ListenPacketOutcome::NotHandled(listen, _) => {
					*self = ConclusionWait(listen);
					Action::WaitForInput
				}
			},
			AccessControlWait(listen) => {
				*self = AccessControlWait(listen);
				Action::WaitForInput
			}
			Rejecting(reason, reject) => {
				*self = Rejecting(reason, reject.clone());
				Action::RejectConnection(session_id, reason, reject)
			}
			Opening => {
				*self = Opening;
				Action::WaitForInput
			}
			Open => {
				*self = Open;
				Action::DelegatePacket(session_id, packet)
			}
			Dropping => Action::DropConnection(session_id),
		}
	}

	pub(super) fn handle_access_control_response(
		&mut self,
		now: Instant,
		session_id: SessionId,
		response: AccessControlResponse,
	) -> Action<'static> {
		use SessionState::*;
		match mem::replace(self, Dropping) {
			AccessControlWait(listen) => match listen.handle_access_control_response(now, response) {
				AccessControlOutcome::Connected(p, c) => {
					*self = Opening;
					Action::OpenConnection(session_id, Box::new((Some(p), c)))
				}
				AccessControlOutcome::Reject(p, r) => {
					let reason = r.reason();
					*self = Rejecting(reason, p.clone());
					Action::RejectConnection(session_id, reason, p)
				}
			},
			ConclusionWait(listen) => {
				*self = ConclusionWait(listen);
				Action::WaitForInput
			}
			Rejecting(reason, reject) => {
				*self = Rejecting(reason, reject.clone());
				Action::RejectConnection(session_id, reason, reject)
			}
			// A verdict that outlived its handshake, now open again from the same address.
			Opening => {
				*self = Opening;
				Action::WaitForInput
			}
			Open => {
				*self = Open;
				Action::WaitForInput
			}
			Dropping => Action::DropConnection(session_id),
		}
	}
}
