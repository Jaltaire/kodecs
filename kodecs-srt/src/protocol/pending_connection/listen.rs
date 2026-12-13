use std::{convert::TryInto, net::SocketAddr};

use crate::Instant;

use crate::{
	connection::Connection,
	packet::*,
	protocol::{handshake::Handshake, time::TimeBase},
	rng::Rng,
	settings::*,
};

use super::{
	AccessControlRequest, AccessControlResponse, ConnectError, ConnectionReject,
	hsv5::{GenHsv5Result, gen_access_control_response, segment_size},
};

#[derive(Debug)]
pub(crate) struct Listen<S> {
	init_settings: ConnInitSettings,
	local_sockid: SocketId,
	/// Draws the keys this side sends later.
	rng: Rng,
	state: S,
}

#[derive(Debug)]
pub(crate) struct ConclusionWait {
	from: SocketAddr,
	cookie: i32,
	induction_response: Packet,
}

#[derive(Debug)]
pub(crate) struct AccessControlWait {
	conclusion: ConclusionWait,
	timestamp: TimeStamp,
	shake: HandshakeControlInfo,
	info: HsV5Info,
	arrived: Instant,
}

#[derive(Debug)]
pub(crate) enum ListenPacketOutcome {
	SendPacket(Listen<ConclusionWait>, (Packet, SocketAddr)),
	RequestAccess(Listen<AccessControlWait>, AccessControlRequest),
	Reject((Packet, SocketAddr), ConnectionReject),
	NotHandled(
		Listen<ConclusionWait>,
		#[cfg_attr(not(test), expect(dead_code, reason = "verified by handshake unit tests"))] ConnectError,
	),
}

#[derive(Debug)]
#[expect(
	clippy::large_enum_variant,
	reason = "short-lived and one per connection, so boxing buys nothing"
)]
pub(crate) enum AccessControlOutcome {
	Connected((Packet, SocketAddr), Connection),
	Reject((Packet, SocketAddr), ConnectionReject),
}

/// The answer to an induction from `shake`: upgrade it to HSv5 and hand back `cookie`.
pub(crate) fn induction_response(
	settings: &ConnInitSettings,
	local_sockid: SocketId,
	timestamp: TimeStamp,
	shake: HandshakeControlInfo,
	cookie: i32,
) -> Packet {
	Packet::Control(ControlPacket {
		timestamp,
		dest_sockid: shake.socket_id,
		control_type: ControlTypes::Handshake(HandshakeControlInfo {
			syn_cookie: cookie,
			socket_id: local_sockid,
			max_segment_size: segment_size(settings, shake.max_segment_size),
			max_flow_size: settings.max_flow_size.min(shake.max_flow_size),
			info: HandshakeVsInfo::V5(HsV5Info::default()),
			..shake
		}),
	})
}

fn make_rejection(
	local_sockid: SocketId,
	response_to: &HandshakeControlInfo,
	from: SocketAddr,
	timestamp: TimeStamp,
	r: ConnectionReject,
) -> ((Packet, SocketAddr), ConnectionReject) {
	let mut shake = HandshakeControlInfo {
		shake_type: ShakeType::Rejection(r.reason()),
		socket_id: local_sockid,
		..response_to.clone()
	};
	// What was refused is only ever parsed, never sent.
	if let HandshakeVsInfo::V5(info) = &mut shake.info {
		info.unsupported = None;
	}
	let packet = ControlPacket {
		timestamp,
		dest_sockid: response_to.socket_id,
		control_type: ControlTypes::Handshake(shake),
	}
	.into();
	((packet, from), r)
}

impl Listen<ConclusionWait> {
	/// A listener that has already answered an induction from `from` with `induction_response`,
	/// carrying `cookie`, and now waits for the conclusion.
	pub(crate) fn concluding(
		init_settings: ConnInitSettings,
		local_sockid: SocketId,
		rng: Rng,
		from: SocketAddr,
		cookie: i32,
		induction_response: Packet,
	) -> Self {
		Listen {
			init_settings,
			local_sockid,
			rng,
			state: ConclusionWait {
				from,
				cookie,
				induction_response,
			},
		}
	}

	pub(crate) fn handle_packet(self, now: Instant, (packet, from): (Packet, SocketAddr)) -> ListenPacketOutcome {
		match packet {
			Packet::Control(control) => match control.control_type {
				ControlTypes::Handshake(shake) => self.wait_for_conclusion(now, from, control.timestamp, shake),
				_ => ListenPacketOutcome::NotHandled(self, ConnectError::HandshakeExpected),
			},
			Packet::Data(data) => ListenPacketOutcome::NotHandled(self, ConnectError::ControlExpected(data)),
		}
	}

	fn wait_for_conclusion(
		self,
		now: Instant,
		from: SocketAddr,
		timestamp: TimeStamp,
		shake: HandshakeControlInfo,
	) -> ListenPacketOutcome {
		// https://tools.ietf.org/html/draft-gg-udt-03#page-10
		// The server, when receiving a handshake packet and the correct cookie,
		// compares the packet size and maximum window size with its own values
		// and set its own values as the smaller ones. The result values are
		// also sent back to the client by a response handshake packet, together
		// with the server's version and initial sequence number. The server is
		// ready for sending/receiving data right after this step is finished.
		// However, it must send back response packet as long as it receives any
		// further handshakes from the same client.

		const VERSION_5: u32 = 5;

		match (shake.shake_type, shake.info.version(), shake.syn_cookie) {
			(ShakeType::Induction, _, _) => {
				let response = self.state.induction_response.clone();
				ListenPacketOutcome::SendPacket(self, (response, from))
			}
			// first induction received, wait for response (with cookie)
			(ShakeType::Conclusion, VERSION_5, syn_cookie) if syn_cookie == self.state.cookie => {
				let incoming = match &shake.info {
					HandshakeVsInfo::V5(hs) => hs.clone(),
					_ => {
						let (packet, r) = make_rejection(
							self.local_sockid,
							&shake,
							from,
							timestamp,
							ConnectionReject::Rejecting(ServerRejectReason::Version.into()),
						);
						return ListenPacketOutcome::Reject(packet, r);
					}
				};

				// Refuse what this crate can't serve before asking access control about it.
				if let Some(unsupported) = incoming.unsupported {
					let (packet, r) = make_rejection(
						self.local_sockid,
						&shake,
						from,
						timestamp,
						ConnectionReject::Rejecting(unsupported.reject_reason()),
					);
					return ListenPacketOutcome::Reject(packet, r);
				}

				let Ok(stream_id) = incoming.sid.clone().map(TryInto::try_into).transpose() else {
					let (packet, r) = make_rejection(
						self.local_sockid,
						&shake,
						from,
						timestamp,
						ConnectionReject::Rejecting(CoreRejectReason::Rogue.into()),
					);
					return ListenPacketOutcome::Reject(packet, r);
				};
				let remote_socket_id = shake.socket_id;
				let local_socket_id = self.local_sockid;

				let next = Listen {
					init_settings: self.init_settings,
					local_sockid: self.local_sockid,
					rng: self.rng,
					state: AccessControlWait {
						conclusion: self.state,
						timestamp,
						shake,
						info: incoming,
						arrived: now,
					},
				};
				ListenPacketOutcome::RequestAccess(
					next,
					AccessControlRequest {
						local_socket_id,
						remote: from,
						remote_socket_id,
						stream_id,
					},
				)
			}
			(ShakeType::Conclusion, VERSION_5, syn_cookie) => {
				let expected = self.state.cookie;
				ListenPacketOutcome::NotHandled(self, ConnectError::InvalidHandshakeCookie(expected, syn_cookie))
			}
			(ShakeType::Conclusion, version, _) => {
				ListenPacketOutcome::NotHandled(self, ConnectError::UnsupportedProtocolVersion(version))
			}
			(_, _, _) => ListenPacketOutcome::NotHandled(self, ConnectError::ConclusionExpected),
		}
	}
}

impl Listen<AccessControlWait> {
	/// The connection's clock starts when the conclusion arrived, and its response is stamped
	/// `now`, at the verdict: libsrt anchors the listener's clock at the response's arrival, so
	/// a stamp from before a slow verdict would delay its playout by the wait.
	pub(crate) fn handle_access_control_response(
		mut self,
		now: Instant,
		response: AccessControlResponse,
	) -> AccessControlOutcome {
		use AccessControlResponse::*;
		let AccessControlWait {
			conclusion,
			timestamp,
			shake,
			info,
			arrived,
		} = self.state;
		match response {
			Accepted(key_settings) => {
				let response = gen_access_control_response(
					arrived,
					&mut self.init_settings,
					self.local_sockid,
					&mut self.rng,
					conclusion.from,
					shake.clone(),
					info,
					key_settings,
				);
				let (hsv5, settings, cipher) = match response {
					GenHsv5Result::Accept(h, c, k) => (h, c, k),
					GenHsv5Result::Reject(r) => {
						let (packet, r) = make_rejection(self.local_sockid, &shake, conclusion.from, timestamp, r);
						return AccessControlOutcome::Reject(packet, r);
					}
				};

				// Stamped on this side's clock, not echoed: libsrt anchors every later
				// timestamp at this one's arrival.
				let resp_handshake = ControlPacket {
					timestamp: TimeBase::new(settings.socket_start_time).timestamp_from(now),
					dest_sockid: shake.socket_id,
					control_type: ControlTypes::Handshake(HandshakeControlInfo {
						syn_cookie: conclusion.cookie,
						socket_id: self.local_sockid,
						max_segment_size: segment_size(&self.init_settings, shake.max_segment_size),
						max_flow_size: settings.max_flow_size,
						info: hsv5,
						shake_type: ShakeType::Conclusion,
						..shake // TODO: this will pass peer wrong
					}),
				};

				// finish the connection
				AccessControlOutcome::Connected(
					(resp_handshake.clone().into(), conclusion.from),
					Connection {
						settings,
						cipher,
						handshake: Handshake::Listener(resp_handshake.control_type),
					},
				)
			}
			Rejected(rr) => {
				let (packet, r) = make_rejection(
					self.local_sockid,
					&shake,
					conclusion.from,
					timestamp,
					ConnectionReject::Rejecting(rr),
				);
				AccessControlOutcome::Reject(packet, r)
			}
			Dropped => {
				let (packet, r) = make_rejection(
					self.local_sockid,
					&shake,
					conclusion.from,
					timestamp,
					ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Peer)),
				);
				AccessControlOutcome::Reject(packet, r)
			}
		}
	}
}

#[cfg(test)]
pub(super) mod test {
	use std::{
		net::{IpAddr, Ipv4Addr},
		time::Duration,
	};

	use crate::rng::test_rng;
	use assert_matches::assert_matches;
	use bytes::Bytes;

	use crate::options::*;

	use super::*;

	fn conn_addr() -> SocketAddr {
		SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8765)
	}

	const COOKIE: i32 = 0x1234_5678;
	const SOCKID: SocketId = SocketId(0x5eed);

	fn random<T>() -> T
	where
		rand::distr::StandardUniform: rand::distr::Distribution<T>,
	{
		test_rng().random()
	}

	/// A listener that answered `test_induction` with `COOKIE`.
	fn listen() -> Listen<ConclusionWait> {
		let settings = ConnInitSettings::default();
		let response = induction_response(&settings, SOCKID, TimeStamp::from_micros(0), test_induction(), COOKIE);
		Listen::concluding(settings, SOCKID, test_rng(), conn_addr(), COOKIE, response)
	}

	/// What `listen` answers `shake` with once access control accepts it with `accepted`.
	fn conclude(shake: HandshakeControlInfo, accepted: Option<KeySettings>) -> AccessControlOutcome {
		let l = listen();
		let ListenPacketOutcome::RequestAccess(l, _) =
			l.handle_packet(Instant::ZERO, (build_hs_pack(shake), conn_addr()))
		else {
			panic!("expected RequestAccess");
		};
		l.handle_access_control_response(Instant::ZERO, AccessControlResponse::Accepted(accepted))
	}

	fn test_induction() -> HandshakeControlInfo {
		HandshakeControlInfo {
			init_seq_num: random(),
			max_segment_size: PacketSize(1316),
			max_flow_size: PacketCount(256_000),
			shake_type: ShakeType::Induction,
			socket_id: random(),
			syn_cookie: 0,
			peer_addr: IpAddr::from([127, 0, 0, 1]),
			info: HandshakeVsInfo::V5(HsV5Info::default()),
		}
	}

	fn test_conclusion() -> HandshakeControlInfo {
		HandshakeControlInfo {
			init_seq_num: random(),
			max_segment_size: PacketSize(1316),
			max_flow_size: PacketCount(256_000),
			shake_type: ShakeType::Conclusion,
			socket_id: random(),
			syn_cookie: COOKIE,
			peer_addr: IpAddr::from([127, 0, 0, 1]),
			info: HandshakeVsInfo::V5(HsV5Info {
				ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
					version: SrtVersion::CURRENT,
					flags: SrtShakeFlags::SUPPORTED,
					send_latency: Duration::from_secs(1),
					recv_latency: Duration::from_secs(2),
				})),
				..Default::default()
			}),
		}
	}

	/// The timestamp of the first data packet `connection` sends for a message at `at`.
	pub(in crate::protocol::pending_connection) fn first_data_timestamp(
		connection: Connection,
		at: Instant,
	) -> TimeStamp {
		let mut connection = crate::connection::DuplexConnection::new(connection);
		connection.handle_data_input(at, Some((at, Bytes::from_static(b"media"))));
		let mut now = at;
		loop {
			while let Some((packet, _)) = connection.next_packet(now) {
				if let Packet::Data(data) = packet {
					return data.timestamp;
				}
			}
			now = connection.check_timers(now);
		}
	}

	fn build_hs_pack(i: HandshakeControlInfo) -> Packet {
		Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: random(),
			control_type: ControlTypes::Handshake(i),
		})
	}

	#[test]
	fn correct() {
		// make sure it returns hs_ext
		assert_matches!(
			conclude(test_conclusion(), None),
			AccessControlOutcome::Connected(
				_,
				Connection {
					handshake: Handshake::Listener(ControlTypes::Handshake(HandshakeControlInfo {
						info: HandshakeVsInfo::V5(HsV5Info { ext_hs: Some(_), .. }),
						..
					})),
					..
				},
			)
		);
	}

	/// The response carries the listener's own clock rather than echoing the caller's: libsrt
	/// anchors the listener's timestamps at the response's arrival minus its timestamp, so a
	/// packet sent a second after the conclusion arrived is stamped a second after the response.
	#[test]
	fn response_carries_the_listeners_clock() {
		let arrived = Instant::from_elapsed(Duration::from_secs(3));
		let request = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(7_000_000),
			dest_sockid: random(),
			control_type: ControlTypes::Handshake(test_conclusion()),
		});
		let ListenPacketOutcome::RequestAccess(l, _) = listen().handle_packet(arrived, (request, conn_addr())) else {
			panic!("expected RequestAccess");
		};
		let AccessControlOutcome::Connected((Packet::Control(response), _), connection) =
			l.handle_access_control_response(arrived, AccessControlResponse::Accepted(None))
		else {
			panic!("expected a connection");
		};
		let later = arrived.saturating_add(Duration::from_secs(1));
		assert_eq!(
			first_data_timestamp(connection, later),
			response.timestamp + Duration::from_secs(1)
		);
	}

	/// The response is stamped when access control answers, not when the request arrived: a
	/// stamp from the arrival would have libsrt anchor the listener's clock at the response's
	/// arrival minus the verdict's wait, so a slow verdict would delay its playout by that wait.
	#[test]
	fn response_is_stamped_at_the_verdict() {
		let arrived = Instant::from_elapsed(Duration::from_secs(3));
		let ListenPacketOutcome::RequestAccess(l, _) =
			listen().handle_packet(arrived, (build_hs_pack(test_conclusion()), conn_addr()))
		else {
			panic!("expected RequestAccess");
		};
		let verdict = arrived.saturating_add(Duration::from_secs(2));
		let AccessControlOutcome::Connected((Packet::Control(response), _), connection) =
			l.handle_access_control_response(verdict, AccessControlResponse::Accepted(None))
		else {
			panic!("expected a connection");
		};
		let later = verdict.saturating_add(Duration::from_secs(1));
		assert_eq!(
			first_data_timestamp(connection, later),
			response.timestamp + Duration::from_secs(1)
		);
	}

	#[test]
	fn send_data_packet() {
		let l = listen();

		let dp = DataPacket {
			seq_number: random(),
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			encryption: DataEncryption::None,
			retransmitted: false,
			message_number: random(),
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: random(),
			payload: Bytes::from(&b"asdf"[..]),
		};
		assert_matches!(
			l.handle_packet(Instant::ZERO, (Packet::Data(dp.clone()), conn_addr())),
			ListenPacketOutcome::NotHandled(_, ConnectError::ControlExpected(d)) if d == dp
		);
	}

	#[test]
	fn send_ack2() {
		let l = listen();

		let a2 = ControlTypes::Ack2(FullAckSeqNumber::INITIAL);
		assert_matches!(
			l.handle_packet(
				Instant::ZERO,
				(
					Packet::Control(ControlPacket {
						timestamp: TimeStamp::from_micros(0),
						dest_sockid: random(),
						control_type: a2.clone()
					}),
					conn_addr()
				),
			),
			ListenPacketOutcome::NotHandled(_, ConnectError::HandshakeExpected)
		);
	}

	#[test]
	fn send_induction_twice() {
		let l = listen();

		// send a rendezvous handshake after an induction

		let mut shake = test_induction();
		shake.shake_type = ShakeType::Waveahand;
		assert_matches!(
			l.handle_packet(Instant::ZERO, (build_hs_pack(shake.clone()), conn_addr())),
			ListenPacketOutcome::NotHandled(_, ConnectError::ConclusionExpected)
		)
	}

	#[test]
	fn send_v4_conclusion() {
		let l = listen();

		let mut c = test_conclusion();
		c.info = HandshakeVsInfo::V4(SocketType::Datagram);

		let resp = l.handle_packet(Instant::ZERO, (build_hs_pack(c), conn_addr()));

		assert_matches!(
			resp,
			ListenPacketOutcome::NotHandled(_, ConnectError::UnsupportedProtocolVersion(4))
		);
	}

	/// A conclusion without a handshake request is refused, as libsrt does, even once access
	/// control has accepted it, so every answer ends the handshake.
	#[test]
	fn send_no_ext_hs_conclusion() {
		let mut c = test_conclusion();
		c.info = HandshakeVsInfo::V5(HsV5Info::default());
		assert_matches!(
			conclude(c, None),
			AccessControlOutcome::Reject(
				_,
				ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Rogue))
			)
		);
	}

	#[test]
	fn reject() {
		let l = listen();

		let ListenPacketOutcome::RequestAccess(l, _) =
			l.handle_packet(Instant::ZERO, (build_hs_pack(test_conclusion()), conn_addr()))
		else {
			panic!("expected RequestAccess");
		};

		let resp = l.handle_access_control_response(
			Instant::ZERO,
			AccessControlResponse::Rejected(RejectReason::Server(ServerRejectReason::Overload)),
		);
		assert_matches!(
			resp,
			AccessControlOutcome::Reject(
				_,
				ConnectionReject::Rejecting(RejectReason::Server(ServerRejectReason::Overload)),
			)
		);
	}

	#[test]
	fn refuses_unsupported_features_before_access_control() {
		let l = listen();

		let shake = HandshakeControlInfo {
			info: HandshakeVsInfo::V5(HsV5Info {
				unsupported: Some(Unsupported::Filter),
				..v5(test_conclusion())
			}),
			..test_conclusion()
		};

		let resp = l.handle_packet(Instant::ZERO, (build_hs_pack(shake), conn_addr()));
		assert_matches!(
			resp,
			ListenPacketOutcome::Reject(
				_,
				ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Filter))
			)
		);
	}

	fn v5(shake: HandshakeControlInfo) -> HsV5Info {
		match shake.info {
			HandshakeVsInfo::V5(info) => info,
			HandshakeVsInfo::V4(_) => unreachable!(),
		}
	}

	fn key_settings(passphrase: &str, key_size: KeySize) -> KeySettings {
		KeySettings {
			direction: MediaDirection::Receive,
			key_size,
			passphrase: Passphrase::try_from(passphrase.to_string()).unwrap(),
		}
	}

	/// A conclusion carrying `ext_km`, answered by access control with `accepted`.
	fn conclude_with_keys(ext_km: Option<SrtControlPacket>, accepted: Option<KeySettings>) -> AccessControlOutcome {
		let shake = HandshakeControlInfo {
			info: HandshakeVsInfo::V5(HsV5Info {
				ext_km,
				..v5(test_conclusion())
			}),
			..test_conclusion()
		};
		conclude(shake, accepted)
	}

	fn key_material(passphrase: &str, key_size: KeySize) -> KeyingMaterialMessage {
		CipherSettings::new_random(
			&key_settings(passphrase, key_size),
			&Default::default(),
			&mut test_rng(),
		)
		.wrap_keying_material()
		.unwrap()
	}

	/// Every key material mismatch a caller can send is refused with libsrt's reason, where
	/// srt-protocol panicked.
	#[test]
	fn refuses_mismatched_key_material() {
		let unsecure = |resp| {
			assert_matches!(
				resp,
				AccessControlOutcome::Reject(
					_,
					ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Unsecure))
				)
			)
		};
		let request = || {
			Some(SrtControlPacket::KeyRefreshRequest(Box::new(key_material(
				"passphrase1",
				KeySize::AES128,
			))))
		};
		let pass = || Some(key_settings("passphrase1", KeySize::AES128));

		// Keys for a listener without a passphrase.
		unsecure(conclude_with_keys(request(), None));
		// A response in place of a request.
		unsecure(conclude_with_keys(
			Some(SrtControlPacket::KeyRefreshResponse(Box::new(key_material(
				"passphrase1",
				KeySize::AES128,
			)))),
			pass(),
		));
		// No keys for a listener with a passphrase.
		unsecure(conclude_with_keys(None, pass()));

		// The wrong passphrase.
		assert_matches!(
			conclude_with_keys(request(), Some(key_settings("passphrase2", KeySize::AES128))),
			AccessControlOutcome::Reject(
				_,
				ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::BadSecret))
			)
		);
	}

	/// The listener keys at the caller's size whatever its own, as libsrt's responder does, and
	/// echoes the key material back.
	#[test]
	fn accepts_the_callers_key_size() {
		let km = key_material("passphrase1", KeySize::AES128);
		let resp = conclude_with_keys(
			Some(SrtControlPacket::KeyRefreshRequest(Box::new(km.clone()))),
			Some(key_settings("passphrase1", KeySize::AES256)),
		);
		let AccessControlOutcome::Connected((Packet::Control(response), _), connection) = resp else {
			panic!("expected a connection, got {resp:?}");
		};
		let cipher = connection.cipher.expect("an encrypted connection");
		assert_eq!(cipher.stream_keys.key_size(), KeySize::AES128);
		let ControlTypes::Handshake(response) = response.control_type else {
			panic!("expected a handshake");
		};
		let info = v5(response);
		assert_eq!(info.key_size, KeySize::AES128);
		assert_eq!(info.ext_km, Some(SrtControlPacket::KeyRefreshResponse(Box::new(km))));
	}

	#[test]
	fn refuses_a_tiny_packet_size() {
		let shake = HandshakeControlInfo {
			max_segment_size: PacketSize(0),
			..test_conclusion()
		};

		assert_matches!(
			conclude(shake, None),
			AccessControlOutcome::Reject(
				_,
				ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Rogue))
			)
		);
	}
}
