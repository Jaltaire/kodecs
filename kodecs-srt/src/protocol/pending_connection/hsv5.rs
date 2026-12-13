//! Defines the HSV5 "state machine"

use std::{
	cmp::{max, min},
	net::SocketAddr,
	time::Duration,
};

use crate::Instant;

use crate::{connection::ConnectionSettings, options::*, packet::*, rng::Rng, settings::*};

use super::{ConnectError, ConnectionReject};

/// The smallest packet size a peer may negotiate, libsrt's smallest `SRTO_MSS`. Below it a
/// message would split into a packet per byte, or never finish splitting at zero.
pub(crate) const MIN_PACKET_SIZE: PacketSize = PacketSize(76);

/// The IPv4, UDP, and SRT header bytes libsrt takes out of the MSS to size a payload.
const PACKET_OVERHEAD: u64 = 20 + 8 + 16;

/// The MSS both sides can send: the smaller of `settings`' and the peer's `mss`.
pub(crate) fn segment_size(settings: &ConnInitSettings, mss: PacketSize) -> PacketSize {
	min(settings.max_segment_size, mss)
}

/// The largest payload the segment both sides can send leaves room for.
fn segment_payload_size(settings: &ConnInitSettings, mss: PacketSize) -> PacketSize {
	PacketSize(segment_size(settings, mss).0.saturating_sub(PACKET_OVERHEAD))
}

/// The largest payload this side sends to a peer advertising `mss`: what our own setting
/// allows, within the segment both sides can send.
fn payload_size(settings: &ConnInitSettings, mss: PacketSize) -> PacketSize {
	let available = segment_payload_size(settings, mss);
	match settings.max_payload_size {
		PacketSize(0) => available,
		limit => min(limit, available),
	}
}

/// A latency as the handshake carries it, in 16-bit milliseconds, so both sides run with the
/// latency the wire says even when `ConnInitSettings` was built without validation.
fn wire_latency(latency: Duration) -> Duration {
	Duration::from_millis(min(latency, MAX_LATENCY).as_millis() as u64)
}

fn handshake_flags(settings: &ConnInitSettings) -> SrtShakeFlags {
	let mut flags = SrtShakeFlags::SUPPORTED;
	if let Some(keys) = &settings.key_settings {
		flags.remove(match keys.direction {
			MediaDirection::Send => SrtShakeFlags::TSBPDRCV,
			MediaDirection::Receive => SrtShakeFlags::TSBPDSND,
		});
	}
	flags.set(
		SrtShakeFlags::TLPKTDROP,
		settings.too_late_packet_drop && flags.contains(SrtShakeFlags::TSBPDRCV),
	);
	flags
}

/// A duplex-capable libsrt peer can serve either application-agreed live direction.
fn supports_direction(settings: &KeySettings, peer: SrtShakeFlags) -> bool {
	peer.contains(match settings.direction {
		MediaDirection::Send => SrtShakeFlags::TSBPDRCV,
		MediaDirection::Receive => SrtShakeFlags::TSBPDSND,
	})
}

#[expect(
	clippy::large_enum_variant,
	reason = "short-lived and one per connection, so boxing buys nothing"
)]
pub(super) enum GenHsv5Result {
	Accept(HandshakeVsInfo, ConnectionSettings, Option<CipherSettings>),
	Reject(ConnectionReject),
}

#[expect(clippy::too_many_arguments, reason = "the handshake's parts, once per connection")]
pub(super) fn gen_access_control_response(
	now: Instant,
	settings: &mut ConnInitSettings,
	local_sockid: SocketId,
	rng: &mut Rng,
	from: SocketAddr,
	with_hsv5: HandshakeControlInfo,
	incoming: HsV5Info,
	key_settings: Option<KeySettings>,
) -> GenHsv5Result {
	// The access control handler's passphrase, for this connection only.
	if let Some(ks) = key_settings {
		settings.key_settings = Some(ks);
	}

	if let Some(unsupported) = incoming.unsupported {
		return GenHsv5Result::Reject(ConnectionReject::Rejecting(unsupported.reject_reason()));
	}

	if segment_size(settings, with_hsv5.max_segment_size) < MIN_PACKET_SIZE
		|| settings.max_flow_size.min(with_hsv5.max_flow_size).0 == 0
	{
		return GenHsv5Result::Reject(ConnectionReject::Rejecting(CoreRejectReason::Rogue.into()));
	}

	// An answer, however late, ends the handshake one way or the other, so a caller that left
	// out its request is refused as libsrt refuses it.
	let Some(SrtControlPacket::HandshakeRequest(hs)) = incoming.ext_hs else {
		return GenHsv5Result::Reject(ConnectionReject::Rejecting(CoreRejectReason::Rogue.into()));
	};

	// Keys come only with a passphrase, and are taken at the size the caller sent them, as
	// libsrt's responder does whatever its own `SRTO_PBKEYLEN`.
	let (cipher, ext_km) = match (&settings.key_settings, &incoming.ext_km) {
		(None, None) => (None, None),
		(Some(ks), Some(SrtControlPacket::KeyRefreshRequest(km))) => {
			if !supports_direction(ks, hs.flags) {
				return GenHsv5Result::Reject(ConnectionReject::Rejecting(ServerRejectReason::BadMode.into()));
			}
			match CipherSettings::new(ks, &settings.key_refresh, km, rng) {
				// libsrt's response echoes the request.
				Ok(cipher) => (Some(cipher), Some(SrtControlPacket::KeyRefreshResponse(km.clone()))),
				Err(_) => {
					return GenHsv5Result::Reject(ConnectionReject::Rejecting(CoreRejectReason::BadSecret.into()));
				}
			}
		}
		// No keys for a passphrase, keys without one, or a response in place of a request.
		_ => return GenHsv5Result::Reject(ConnectionReject::Rejecting(CoreRejectReason::Unsecure.into())),
	};

	let sid = if let HandshakeVsInfo::V5(info) = &with_hsv5.info {
		info.sid.clone()
	} else {
		None
	};

	// Stateless inductions yield no RTT sample. Use libsrt's initial estimate.
	const INITIAL_RTT: Duration = Duration::from_millis(100);
	let send_latency = max(wire_latency(settings.send_latency), hs.recv_latency);
	let recv_latency = max(wire_latency(settings.recv_latency), hs.send_latency);

	GenHsv5Result::Accept(
		HandshakeVsInfo::V5(HsV5Info {
			key_size: cipher
				.as_ref()
				.map_or(KeySize::Unspecified, |c| c.stream_keys.key_size()),
			ext_hs: Some(SrtControlPacket::HandshakeResponse(SrtHandshake {
				version: SrtVersion::CURRENT,
				flags: handshake_flags(settings),
				send_latency,
				recv_latency,
			})),
			ext_km,
			sid,
			unsupported: None,
		}),
		ConnectionSettings {
			remote: from,
			rtt: INITIAL_RTT,
			socket_start_time: now.saturating_sub(INITIAL_RTT / 2), // initiate happened 0.5RTT ago
			remote_sockid: with_hsv5.socket_id,
			init_seq_num: with_hsv5.init_seq_num,
			stream_id: incoming.sid,
			max_flow_size: min(settings.max_flow_size, with_hsv5.max_flow_size),
			max_payload_size: payload_size(settings, with_hsv5.max_segment_size),
			max_recv_payload_size: segment_payload_size(settings, with_hsv5.max_segment_size),
			send_tsbpd_latency: send_latency,
			recv_tsbpd_latency: recv_latency,
			bandwidth: settings.bandwidth.clone(),
			local_sockid,
			recv_buffer_size: settings.recv_buffer_size,
			send_buffer_size: settings.send_buffer_size,
			statistics_interval: settings.statistics_interval,
			peer_idle_timeout: settings.peer_idle_timeout,
			too_late_packet_drop: settings.too_late_packet_drop && hs.flags.contains(SrtShakeFlags::TSBPDSND),
			peer_too_late_packet_drop: hs.flags.contains(SrtShakeFlags::TSBPDRCV | SrtShakeFlags::TLPKTDROP),
			peer_last_seen: now,
		},
		cipher,
	)
}

#[derive(Debug)]
pub(super) struct StartedInitiator {
	sent_keys: Option<KeyingMaterialMessage>,
	cipher: Option<CipherSettings>,
	settings: ConnInitSettings,
	streamid: Option<String>,
	initiate_time: Instant,
}

pub(super) fn start_hsv5_initiation(
	settings: ConnInitSettings,
	streamid: Option<String>,
	now: Instant,
	rng: &mut Rng,
) -> (HandshakeVsInfo, StartedInitiator) {
	// An empty stream id has no SID extension: a zero-length block is malformed on the wire.
	let streamid = streamid.filter(|id| !id.is_empty());
	let cipher = settings
		.key_settings
		.as_ref()
		.map(|ks| CipherSettings::new_random(ks, &settings.key_refresh, rng));
	let sent_keys = cipher.as_ref().and_then(CipherSettings::wrap_keying_material);

	(
		HandshakeVsInfo::V5(HsV5Info {
			key_size: settings
				.key_settings
				.as_ref()
				.map_or(KeySize::Unspecified, |ks| ks.key_size),
			ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
				version: SrtVersion::CURRENT,
				flags: handshake_flags(&settings),
				send_latency: wire_latency(settings.send_latency),
				recv_latency: wire_latency(settings.recv_latency),
			})),
			ext_km: sent_keys
				.clone()
				.map(|km| SrtControlPacket::KeyRefreshRequest(Box::new(km))),
			sid: streamid.clone(),
			unsupported: None,
		}),
		StartedInitiator {
			sent_keys,
			cipher,
			settings,
			streamid,
			initiate_time: now,
		},
	)
}

impl StartedInitiator {
	/// Whether the listener's response keys the connection as this side asked: it echoes the
	/// key material sent, or carries none when none was.
	pub(super) fn accepts_key_material(&self, response: &HandshakeVsInfo) -> bool {
		let ext_km = match response {
			HandshakeVsInfo::V5(hs) => hs.ext_km.as_ref(),
			HandshakeVsInfo::V4(_) => None,
		};
		match (&self.sent_keys, ext_km) {
			(None, None) => true,
			(Some(sent), Some(SrtControlPacket::KeyRefreshResponse(reply))) => sent == reply.as_ref(),
			_ => false,
		}
	}

	#[expect(clippy::result_large_err, reason = "once per handshake")]
	pub(super) fn finish_hsv5_initiation(
		self,
		response: &HandshakeControlInfo,
		from: SocketAddr,
		local_sockid: SocketId,
		now: Instant,
	) -> Result<(ConnectionSettings, Option<CipherSettings>), (Self, ConnectError)> {
		let incoming = match &response.info {
			HandshakeVsInfo::V5(hs) => hs,
			i => return Err((self, ConnectError::UnsupportedProtocolVersion(i.version()))),
		};

		let hs = match incoming.ext_hs {
			Some(SrtControlPacket::HandshakeResponse(hs)) => hs,
			Some(_) => return Err((self, ConnectError::ExpectedHsResp)),
			None => return Err((self, ConnectError::ExpectedExtFlags)),
		};

		// validate response
		if self
			.settings
			.key_settings
			.as_ref()
			.is_some_and(|keys| !supports_direction(keys, hs.flags))
		{
			return Err((self, ConnectError::IncompatibleMediaDirection));
		}
		let settings = ConnectionSettings {
			remote: from,
			rtt: now - self.initiate_time,
			socket_start_time: self.initiate_time,
			init_seq_num: response.init_seq_num,
			remote_sockid: response.socket_id,
			stream_id: self.streamid,
			max_flow_size: min(self.settings.max_flow_size, response.max_flow_size),
			max_payload_size: payload_size(&self.settings, response.max_segment_size),
			max_recv_payload_size: segment_payload_size(&self.settings, response.max_segment_size),
			send_tsbpd_latency: max(wire_latency(self.settings.send_latency), hs.recv_latency),
			recv_tsbpd_latency: max(wire_latency(self.settings.recv_latency), hs.send_latency),
			bandwidth: self.settings.bandwidth,
			local_sockid,
			recv_buffer_size: self.settings.recv_buffer_size,
			send_buffer_size: self.settings.send_buffer_size,
			statistics_interval: self.settings.statistics_interval,
			peer_idle_timeout: self.settings.peer_idle_timeout,
			too_late_packet_drop: self.settings.too_late_packet_drop && hs.flags.contains(SrtShakeFlags::TSBPDSND),
			peer_too_late_packet_drop: hs.flags.contains(SrtShakeFlags::TSBPDRCV | SrtShakeFlags::TLPKTDROP),
			peer_last_seen: now,
		};
		Ok((settings, self.cipher))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn negotiated_latency_matches_wire_milliseconds() {
		assert_eq!(wire_latency(Duration::from_micros(120_900)), Duration::from_millis(120));
	}

	/// An empty stream id sends no SID extension, whose empty block a peer would refuse.
	#[test]
	fn an_empty_stream_id_sends_no_extension() {
		let (HandshakeVsInfo::V5(info), _) = start_hsv5_initiation(
			ConnInitSettings::default(),
			Some(String::new()),
			Instant::ZERO,
			&mut crate::rng::test_rng(),
		) else {
			panic!("HSv5");
		};
		assert_eq!(info.sid, None);
	}

	/// The MSS is a whole IP packet, so a payload is the smaller MSS less the headers, and never
	/// more than this side's own setting.
	#[test]
	fn the_payload_fits_the_smaller_mss() {
		let settings = ConnInitSettings::default();
		assert_eq!(settings.max_segment_size, PacketSize(1500));
		assert_eq!(payload_size(&settings, PacketSize(1500)), PacketSize(1316));
		assert_eq!(payload_size(&settings, PacketSize(9000)), PacketSize(1316));
		assert_eq!(segment_size(&settings, PacketSize(9000)), PacketSize(1500));
		// What libsrt sends a caller that advertised its payload size as the MSS.
		assert_eq!(payload_size(&settings, PacketSize(1316)), PacketSize(1272));
		assert_eq!(payload_size(&settings, MIN_PACKET_SIZE), PacketSize(32));
		let uncapped = ConnInitSettings {
			max_payload_size: PacketSize(0),
			..settings
		};
		assert_eq!(payload_size(&uncapped, PacketSize(1500)), PacketSize(1456));
	}
}
