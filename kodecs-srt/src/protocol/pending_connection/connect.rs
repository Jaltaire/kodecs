use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};

use crate::Instant;

use ConnectError::*;
use rand::CryptoRng;
use tracing::info;

use crate::{
	connection::Connection, options::StreamId, packet::*, protocol::handshake::Handshake, rng::Rng,
	settings::ConnInitSettings,
};

use super::{
	ConclusionError, ConnectError, ConnectionReject,
	hsv5::{MIN_PACKET_SIZE, StartedInitiator, segment_size, start_hsv5_initiation},
};

mod sealed {
	#[expect(
		unnameable_types,
		reason = "sealed typestate trait prevents downstream implementations"
	)]
	pub trait Sealed {}
}

/// Marker trait for the phase of an SRT caller's [`Connect`] handshake.
///
/// The handshake advances strictly forward:
/// - [`Configured`]: initial state before sending the induction packet (`Connect::start`).
/// - [`InductionWait`]: waiting for the listener's induction reply.
/// - [`ConclusionWait`]: waiting for the listener's conclusion reply, which consumes the
///   handshake and yields a [`Connection`].
pub trait ConnectState: sealed::Sealed {}

/// Initial state before the induction packet has been sent.
#[derive(Debug)]
pub struct Configured;

impl sealed::Sealed for Configured {}
impl ConnectState for Configured {}

/// Waiting for the listener's induction response; retains the induction packet for retransmission.
#[derive(Debug)]
pub struct InductionWait {
	packet: Packet,
}

impl sealed::Sealed for InductionWait {}
impl ConnectState for InductionWait {}

/// Waiting for the listener's conclusion response; retains the conclusion packet and HSv5 initiator.
#[derive(Debug)]
pub struct ConclusionWait {
	packet: ControlPacket,
	/// When the first conclusion was sent, which starts this side's clock.
	sent: Instant,
	syn_cookie: i32,
	init_seq_num: SeqNumber,
	initiator: StartedInitiator,
}

impl sealed::Sealed for ConclusionWait {}
impl ConnectState for ConclusionWait {}

/// Outcome of feeding a received packet into [`Connect<InductionWait>::handle_packet`].
#[derive(Debug)]
#[expect(
	clippy::large_enum_variant,
	reason = "short-lived and one per connection, so boxing buys nothing"
)]
pub enum InductionStep {
	/// Induction succeeded: send the conclusion packet and continue in [`ConclusionWait`].
	Concluding(Connect<ConclusionWait>, (Packet, SocketAddr)),
	/// No state change (unsolicited packet or transient `ConnectionReset`).
	Pending(Connect<InductionWait>),
	/// The packet was malformed or unexpected; stay in [`InductionWait`].
	NotHandled(Connect<InductionWait>, ConnectError),
	/// Fatal I/O error; the handshake cannot continue.
	Failure(io::Error),
}

/// Outcome of feeding a received packet into [`Connect<ConclusionWait>::handle_packet`].
#[derive(Debug)]
pub enum ConclusionStep {
	/// Handshake succeeded and produced an open [`Connection`].
	Connected(Connection),
	/// The listener rejected the connection.
	Rejected(ConnectionReject),
	/// No state change (unsolicited packet, duplicate induction, or transient `ConnectionReset`).
	Pending(Connect<ConclusionWait>),
	/// The packet was malformed or unexpected; stay in [`ConclusionWait`].
	NotHandled(Connect<ConclusionWait>, ConnectError),
	/// Fatal I/O or negotiation error; the handshake cannot continue.
	Failure(io::Error),
}

/// An SRT caller handshake in phase `S`.
#[derive(Debug)]
pub struct Connect<S: ConnectState = Configured> {
	remote: SocketAddr,
	local_addr: IpAddr,
	init_settings: ConnInitSettings,
	streamid: Option<StreamId>,
	pub(crate) local_sockid: SocketId,
	pub(crate) starting_send_seqnum: SeqNumber,
	/// Draws the connection's keys.
	rng: Rng,
	state: S,
}

impl<S: ConnectState> Connect<S> {
	fn transition<N: ConnectState>(self, state: N) -> Connect<N> {
		Connect {
			remote: self.remote,
			local_addr: self.local_addr,
			init_settings: self.init_settings,
			streamid: self.streamid,
			local_sockid: self.local_sockid,
			starting_send_seqnum: self.starting_send_seqnum,
			rng: self.rng,
			state,
		}
	}
}

impl Connect<Configured> {
	/// Configure a new caller handshake targeting `remote`, drawing its socket id, sequence
	/// numbers, and keys from `rng`.
	pub fn new(
		remote: SocketAddr,
		local_addr: IpAddr,
		init_settings: ConnInitSettings,
		streamid: Option<StreamId>,
		rng: &mut (impl CryptoRng + ?Sized),
	) -> Self {
		let mut rng = Rng::from_source(rng);
		Connect {
			remote,
			local_addr,
			init_settings,
			streamid,
			local_sockid: rng.random(),
			starting_send_seqnum: rng.random(),
			rng,
			state: Configured,
		}
	}

	/// Build the initial induction packet and advance to [`InductionWait`].
	pub fn start(self) -> (Connect<InductionWait>, (Packet, SocketAddr)) {
		let packet = Packet::Control(ControlPacket {
			dest_sockid: SocketId(0),
			timestamp: TimeStamp::from_micros(0), // TODO: this is not zero in the reference implementation
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				init_seq_num: self.starting_send_seqnum,
				max_segment_size: self.init_settings.max_segment_size,
				max_flow_size: self.init_settings.max_flow_size,
				socket_id: self.local_sockid,
				shake_type: ShakeType::Induction,
				peer_addr: self.local_addr,
				syn_cookie: 0,
				info: HandshakeVsInfo::V4(SocketType::Datagram),
			}),
		});
		let remote = self.remote;
		let next = self.transition(InductionWait { packet: packet.clone() });
		(next, (packet, remote))
	}
}

impl Connect<InductionWait> {
	/// Return the induction packet to retransmit on timeout.
	pub fn retransmit(&self) -> (Packet, SocketAddr) {
		(self.state.packet.clone(), self.remote)
	}

	/// Process an incoming packet while waiting for the listener's induction response.
	pub fn handle_packet(mut self, packet: ReceivePacketResult, now: Instant) -> InductionStep {
		use ReceivePacketError::*;
		match packet {
			Ok((packet, _)) if packet.dest_sockid() != self.local_sockid => InductionStep::Pending(self),
			Ok((Packet::Control(control), from)) => match control.control_type {
				ControlTypes::Handshake(info) => match (info.shake_type, &info.info, from) {
					(ShakeType::Induction, HandshakeVsInfo::V5 { .. }, from) if from == self.remote => {
						let (hsv5, initiator) = start_hsv5_initiation(
							self.init_settings.clone(),
							self.streamid.as_deref().cloned(),
							now,
							&mut self.rng,
						);
						let syn_cookie = info.syn_cookie;
						let init_seq_num = self.starting_send_seqnum;

						// Send back a packet with the same syn cookie, stamped on this side's clock,
						// which starts now: libsrt anchors every later timestamp at this one's
						// arrival, so echoing the listener's clock would skew its playout.
						let packet = ControlPacket {
							timestamp: TimeStamp::MIN,
							dest_sockid: SocketId(0),
							control_type: ControlTypes::Handshake(HandshakeControlInfo {
								shake_type: ShakeType::Conclusion,
								socket_id: self.local_sockid,
								info: hsv5,
								init_seq_num,
								..info
							}),
						};
						let next = self.transition(ConclusionWait {
							packet: packet.clone(),
							sent: now,
							syn_cookie,
							init_seq_num,
							initiator,
						});
						InductionStep::Concluding(next, (Packet::Control(packet), from))
					}
					(ShakeType::Induction, HandshakeVsInfo::V5 { .. }, from) => {
						let expected = self.remote;
						InductionStep::NotHandled(self, UnexpectedHost(expected, from))
					}
					(ShakeType::Induction, version, _) => {
						InductionStep::NotHandled(self, UnsupportedProtocolVersion(version.version()))
					}
					(_, _, _) => InductionStep::NotHandled(self, InductionExpected),
				},
				_ => InductionStep::NotHandled(self, HandshakeExpected),
			},
			Ok((Packet::Data(data), _)) => InductionStep::NotHandled(self, ControlExpected(data)),
			Err(Io(error)) if error.kind() == ErrorKind::ConnectionReset => {
				info!("ConnectionReset received, listener may not have opened the port yet...");
				InductionStep::Pending(self)
			}
			Err(Io(error)) => InductionStep::Failure(error),
			Err(Parse(e)) => InductionStep::NotHandled(self, ConnectError::ParseFailed(e)),
		}
	}
}

impl Connect<ConclusionWait> {
	/// Return the conclusion packet to retransmit on timeout at `now`.
	///
	/// It is stamped with the time since the first conclusion was sent: libsrt anchors the
	/// caller's clock at the arrival of whichever conclusion reaches it, so a retransmission
	/// stamped 0 would delay the caller's playout by however late it arrived.
	pub fn retransmit(&self, now: Instant) -> (Packet, SocketAddr) {
		let mut packet = self.state.packet.clone();
		packet.timestamp = packet.timestamp + now.saturating_duration_since(self.state.sent);
		(Packet::Control(packet), self.remote)
	}

	/// Process an incoming packet while waiting for the listener's conclusion response.
	pub fn handle_packet(self, packet: ReceivePacketResult, now: Instant) -> ConclusionStep {
		use ReceivePacketError::*;
		match packet {
			Ok((packet, _)) if packet.dest_sockid() != self.local_sockid => ConclusionStep::Pending(self),
			Ok((Packet::Control(control), from)) => match control.control_type {
				ControlTypes::Handshake(shake) => {
					// libsrt can rebuild a reply to a retry with a zero cookie.
					if (shake.syn_cookie != 0 && shake.syn_cookie != self.state.syn_cookie)
						|| shake.init_seq_num != self.state.init_seq_num
					{
						return ConclusionStep::Pending(self);
					}
					match (shake.shake_type, shake.info.version(), from) {
						(ShakeType::Conclusion, 5, from) if from == self.remote => {
							if self.init_settings.max_flow_size.min(shake.max_flow_size).0 == 0 {
								return ConclusionStep::Failure(io::Error::new(
									ErrorKind::ConnectionRefused,
									"listener negotiated a zero flight window",
								));
							}
							// A listener that answers with what this crate can't speak never will.
							let refused = match &shake.info {
								HandshakeVsInfo::V5(HsV5Info {
									unsupported: Some(unsupported),
									..
								}) => Some(ConclusionError::Unsupported(*unsupported)),
								_ if segment_size(&self.init_settings, shake.max_segment_size) < MIN_PACKET_SIZE => {
									Some(ConclusionError::PacketSizeTooSmall(shake.max_segment_size))
								}
								_ if !self.state.initiator.accepts_key_material(&shake.info) => {
									Some(ConclusionError::Unsecure)
								}
								_ => None,
							};
							if let Some(refused) = refused {
								return ConclusionStep::Failure(io::Error::new(ErrorKind::ConnectionRefused, refused));
							}

							let Self {
								remote,
								local_addr,
								init_settings,
								streamid,
								local_sockid,
								starting_send_seqnum,
								rng,
								state:
									ConclusionWait {
										packet,
										sent,
										syn_cookie,
										init_seq_num,
										initiator,
									},
							} = self;
							let (settings, cipher) =
								match initiator.finish_hsv5_initiation(&shake, from, local_sockid, now) {
									Ok(s) => s,
									Err((_, e @ ConnectError::IncompatibleMediaDirection)) => {
										return ConclusionStep::Failure(io::Error::new(
											ErrorKind::ConnectionRefused,
											e,
										));
									}
									Err((initiator, rr)) => {
										return ConclusionStep::NotHandled(
											Connect {
												remote,
												local_addr,
												init_settings,
												streamid,
												local_sockid,
												starting_send_seqnum,
												rng,
												state: ConclusionWait {
													packet,
													sent,
													syn_cookie,
													init_seq_num,
													initiator,
												},
											},
											rr,
										);
									}
								};

							ConclusionStep::Connected(Connection {
								settings,
								cipher,
								handshake: Handshake::Connector,
							})
						}
						(ShakeType::Conclusion, 5, from) => {
							let expected = self.remote;
							ConclusionStep::NotHandled(self, UnexpectedHost(expected, from))
						}
						(ShakeType::Conclusion, version, _) => {
							ConclusionStep::NotHandled(self, UnsupportedProtocolVersion(version))
						}
						(ShakeType::Rejection(rej), _, from) if from == self.remote => {
							ConclusionStep::Rejected(ConnectionReject::Rejected(rej))
						}
						(ShakeType::Rejection(_), _, from) => {
							let expected = self.remote;
							ConclusionStep::NotHandled(self, UnexpectedHost(expected, from))
						}
						(ShakeType::Induction, _, _) => ConclusionStep::Pending(self),
						(_, _, _) => ConclusionStep::NotHandled(self, ConclusionExpected),
					}
				}
				_ => ConclusionStep::NotHandled(self, HandshakeExpected),
			},
			Ok((Packet::Data(data), _)) => ConclusionStep::NotHandled(self, ControlExpected(data)),
			Err(Io(error)) if error.kind() == ErrorKind::ConnectionReset => {
				info!("ConnectionReset received, listener may not have opened the port yet...");
				ConclusionStep::Pending(self)
			}
			Err(Io(error)) => ConclusionStep::Failure(error),
			Err(Parse(e)) => ConclusionStep::NotHandled(self, ConnectError::ParseFailed(e)),
		}
	}
}

#[cfg(test)]
mod test {
	use std::time::Duration;

	use crate::rng::test_rng;
	use assert_matches::assert_matches;
	use rand::SeedableRng;

	use crate::{
		options::{self, PacketCount, PacketSize},
		protocol::pending_connection::ConnectionReject,
	};

	use super::*;

	const TEST_SOCKID: SocketId = SocketId(7655);

	fn random<T>() -> T
	where
		rand::distr::StandardUniform: rand::distr::Distribution<T>,
	{
		test_rng().random()
	}

	#[test]
	fn reject() {
		let (c, _) = test_connect(Some("#!::u=test".parse().unwrap())).start();

		let first = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: TEST_SOCKID,
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				syn_cookie: 5554,
				socket_id: SocketId(5678),
				info: HandshakeVsInfo::V5(HsV5Info::default()),
				init_seq_num: random(),
				max_segment_size: PacketSize(8192),
				max_flow_size: PacketCount(1234),
				shake_type: ShakeType::Induction,
				peer_addr: [127, 0, 0, 1].into(),
			}),
		});

		let InductionStep::Concluding(c, (packet, _)) = c.handle_packet(Ok((first, test_remote())), Instant::ZERO)
		else {
			panic!("expected conclusion transition");
		};
		assert_matches!(
			packet,
			Packet::Control(ControlPacket {
				control_type: ControlTypes::Handshake(HandshakeControlInfo {
					shake_type: ShakeType::Conclusion,
					socket_id,
					syn_cookie: 5554,
					..
				}), ..
			}) if socket_id == TEST_SOCKID
		);

		// send rejection
		let rejection = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: TEST_SOCKID,
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				init_seq_num: c.starting_send_seqnum,
				max_segment_size: PacketSize(8192),
				max_flow_size: PacketCount(1234),
				shake_type: ShakeType::Rejection(RejectReason::Server(ServerRejectReason::BadMode)),
				socket_id: SocketId(5678),
				syn_cookie: 5554,
				peer_addr: [127, 0, 0, 1].into(),
				info: HandshakeVsInfo::V5(HsV5Info::default()),
			}),
		});

		let resp = c.handle_packet(Ok((rejection, test_remote())), Instant::ZERO);
		assert_matches!(
			resp,
			ConclusionStep::Rejected(ConnectionReject::Rejected(RejectReason::Server(
				ServerRejectReason::BadMode
			)))
		);
	}

	/// The conclusion carries the caller's own clock rather than echoing the listener's: libsrt
	/// anchors the caller's timestamps at the conclusion's arrival minus its timestamp, so a
	/// packet sent a second after the conclusion is stamped a second after it.
	#[test]
	fn conclusion_carries_the_callers_clock() {
		assert_listener_anchors_the_callers_clock(None);
	}

	/// A listener that only receives a retransmitted conclusion anchors the caller's clock at the
	/// connection's start, not the retransmission's, so the lost first conclusion delays nothing.
	#[test]
	fn retransmitted_conclusion_carries_the_callers_clock() {
		assert_listener_anchors_the_callers_clock(Some(Duration::from_millis(300)));
	}

	/// Connects with the first conclusion, or with one retransmitted `lost` later, and asserts the
	/// listener's anchor puts a packet sent a second after that conclusion arrives a second after it.
	fn assert_listener_anchors_the_callers_clock(lost: Option<Duration>) {
		use crate::protocol::pending_connection::{
			AccessControlResponse,
			listen::{AccessControlOutcome, Listen, ListenPacketOutcome, test::first_data_timestamp},
		};

		let caller: SocketAddr = ([127, 0, 0, 1], 7777).into();
		let (c, _) = test_connect(None).start();
		// The listener's clock is far from the caller's.
		let induction = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(5_000_000),
			dest_sockid: TEST_SOCKID,
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				syn_cookie: 5554,
				socket_id: SocketId(5678),
				info: HandshakeVsInfo::V5(HsV5Info::default()),
				init_seq_num: random(),
				max_segment_size: PacketSize(1500),
				max_flow_size: PacketCount(8192),
				shake_type: ShakeType::Induction,
				peer_addr: [127, 0, 0, 1].into(),
			}),
		});
		let sent = Instant::from_elapsed(Duration::from_secs(2));
		let InductionStep::Concluding(c, (conclusion, _)) =
			c.handle_packet(Ok((induction.clone(), test_remote())), sent)
		else {
			panic!("expected conclusion transition");
		};
		let (arrived, conclusion) = match lost {
			None => (sent, conclusion),
			Some(lost) => {
				let resent = sent.saturating_add(lost);
				(resent, c.retransmit(resent).0)
			}
		};

		let listener = Listen::concluding(
			ConnInitSettings::default(),
			SocketId(5678),
			test_rng(),
			caller,
			5554,
			induction,
		);
		let ListenPacketOutcome::RequestAccess(listener, _) =
			listener.handle_packet(arrived, (conclusion.clone(), caller))
		else {
			panic!("expected RequestAccess");
		};
		let AccessControlOutcome::Connected((response, _), _) =
			listener.handle_access_control_response(arrived, AccessControlResponse::Accepted(None))
		else {
			panic!("expected the listener to accept");
		};
		let ConclusionStep::Connected(connection) = c.handle_packet(Ok((response, test_remote())), arrived) else {
			panic!("expected a connection");
		};

		let Packet::Control(conclusion) = conclusion else {
			panic!("a conclusion is a control packet");
		};
		let later = arrived.saturating_add(Duration::from_secs(1));
		assert_eq!(
			first_data_timestamp(connection, later),
			conclusion.timestamp + Duration::from_secs(1)
		);
	}

	fn test_remote() -> SocketAddr {
		([127, 0, 0, 1], 6666).into()
	}

	fn test_connect(sid: Option<StreamId>) -> Connect<Configured> {
		let mut connect = Connect::new(
			test_remote(),
			[127, 0, 0, 1].into(),
			ConnInitSettings {
				send_latency: Duration::from_millis(20),
				recv_latency: Duration::from_millis(20),
				bandwidth: Default::default(),
				statistics_interval: Duration::from_secs(1),
				recv_buffer_size: options::PacketCount(8192),
				send_buffer_size: options::PacketCount(8192),
				max_segment_size: options::PacketSize(1500),
				max_payload_size: options::PacketSize(1456),
				max_flow_size: options::PacketCount(8192),
				peer_idle_timeout: Duration::from_secs(5),
				too_late_packet_drop: true,
				key_settings: None,
				key_refresh: Default::default(),
			},
			sid,
			&mut rand::rngs::StdRng::seed_from_u64(1),
		);
		connect.local_sockid = TEST_SOCKID;
		connect
	}
}
