mod status;
pub(crate) use status::*;

use std::{
	convert::TryFrom,
	fmt::{self, Debug},
	io,
	net::SocketAddr,
	time::Duration,
};

use crate::Instant;

use bytes::Bytes;

use crate::{
	options::*,
	packet::*,
	protocol::{
		handshake::Handshake,
		output::Output,
		receiver::{Receiver, ReceiverContext},
		sender::{Sender, SenderContext},
		time::{Rtt, Timers},
	},
	settings::CipherSettings,
	statistics::SocketStatistics,
};

#[derive(Debug, Eq, PartialEq)]
pub struct Connection {
	pub settings: ConnectionSettings,
	/// The keys, if the connection is encrypted, which only its media direction gets.
	pub(crate) cipher: Option<CipherSettings>,
	pub(crate) handshake: Handshake,
}

#[derive(Debug, Eq, PartialEq, Clone)]
pub struct ConnectionSettings {
	/// The remote socket to send & receive to
	pub remote: SocketAddr,

	/// The socket id of the UDT entity on the other side
	pub(crate) remote_sockid: SocketId,

	/// The local UDT socket id
	pub(crate) local_sockid: SocketId,

	/// The time that this socket started at, used to develop timestamps
	/// This is precisely the time that the Initiator sends the first packet (or an approximation if not the initiator, assuming symmetrical latency)
	pub(crate) socket_start_time: Instant,

	/// the initial RTT, to be used with TSBPD
	pub rtt: Duration,

	/// The first sequence number that will be sent/received
	pub(crate) init_seq_num: SeqNumber,

	/// The largest payload a data packet carries, which splits larger messages
	pub max_payload_size: PacketSize,

	/// The largest payload the peer may send: the negotiated MSS less the headers. A larger
	/// data packet is refused before it is decrypted or buffered.
	pub(crate) max_recv_payload_size: PacketSize,

	/// The maximum flow size
	pub(crate) max_flow_size: PacketCount,

	/// The TSBPD of the connection--the max of each side's respective latencies
	pub send_tsbpd_latency: Duration,
	pub recv_tsbpd_latency: Duration,

	/// The Too-Late Packet Drop (TLPKTDROP) mechanism allows the sender to
	/// drop packets that have no chance to be delivered in time, and allows
	/// the receiver to skip missing packets that have not been delivered in time
	pub too_late_packet_drop: bool,
	/// Whether the peer can skip late data we send.
	pub peer_too_late_packet_drop: bool,
	/// Last peer activity during connection establishment.
	pub(crate) peer_last_seen: Instant,

	pub peer_idle_timeout: Duration,

	/// Size of the receive buffer, in packets
	pub recv_buffer_size: PacketCount,
	/// Size of the send buffer, in packets
	pub send_buffer_size: PacketCount,
	pub stream_id: Option<String>,
	pub(crate) bandwidth: LiveBandwidthMode,
	pub(crate) statistics_interval: Duration,
}

#[derive(Debug)]
pub struct DuplexConnection {
	settings: ConnectionSettings,
	/// The one direction media flows in, if the connection is encrypted.
	encrypted: Option<MediaDirection>,
	timers: Timers,
	handshake: Handshake,
	output: Output,
	sender: Sender,
	receiver: Receiver,
	stats: SocketStatistics,
	/// Whether the statistics timer fired since the driver last took a report.
	statistics_due: bool,
	status: ConnectionStatus,
}

#[derive(Clone, Eq, PartialEq)]
pub enum Action<'a> {
	ReleaseData((Instant, Bytes)),
	SendPacket((Packet, SocketAddr)),
	UpdateStatistics(&'a SocketStatistics),
	WaitForData(Duration),
	Close,
}

pub enum Input {
	Data(Option<(Instant, Bytes)>),
	Packet(ReceivePacketResult),
	DataReleased,
	PacketSent,
	StatisticsUpdated,
	Timer,
}

/// Media as logs show it: its time and length, never its bytes.
struct Media<'a>(&'a (Instant, Bytes));

impl Debug for Media<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{:?} {} bytes", self.0.0, self.0.1.len())
	}
}

impl Debug for Input {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Input::Data(data) => f.debug_tuple("Data").field(&data.as_ref().map(Media)).finish(),
			Input::Packet(packet) => f.debug_tuple("Packet").field(packet).finish(),
			Input::DataReleased => f.write_str("DataReleased"),
			Input::PacketSent => f.write_str("PacketSent"),
			Input::StatisticsUpdated => f.write_str("StatisticsUpdated"),
			Input::Timer => f.write_str("Timer"),
		}
	}
}

impl Debug for Action<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Action::ReleaseData(data) => f.debug_tuple("ReleaseData").field(&Media(data)).finish(),
			Action::SendPacket(packet) => f.debug_tuple("SendPacket").field(packet).finish(),
			Action::UpdateStatistics(stats) => f.debug_tuple("UpdateStatistics").field(stats).finish(),
			Action::WaitForData(wait) => f.debug_tuple("WaitForData").field(wait).finish(),
			Action::Close => f.write_str("Close"),
		}
	}
}

impl DuplexConnection {
	pub fn new(connection: Connection) -> DuplexConnection {
		let settings = connection.settings;
		let encrypted = connection.cipher.as_ref().map(|cipher| cipher.direction);
		let (send_cipher, receive_cipher) = match connection.cipher {
			Some(cipher) if cipher.direction == MediaDirection::Send => (Some(cipher), None),
			cipher => (None, cipher),
		};

		DuplexConnection {
			encrypted,
			handshake: connection.handshake,
			output: Output::new(&settings),
			status: ConnectionStatus::with_timeouts(settings.send_tsbpd_latency * 2, settings.recv_tsbpd_latency * 2),
			timers: Timers::new(
				settings.peer_last_seen,
				settings.statistics_interval,
				settings.peer_idle_timeout,
				&Rtt::initial(settings.rtt),
			),
			stats: SocketStatistics::new(),
			statistics_due: false,
			receiver: Receiver::new(&settings, receive_cipher),
			sender: Sender::new(&settings, send_cipher),
			settings,
		}
	}

	pub fn handle_input(&mut self, now: Instant, input: Input) -> Action<'_> {
		self.debug(now, "input", &input);

		match input {
			Input::Data(data) => self.handle_data_input(now, data),
			Input::Packet(packet) => self.handle_packet_input(now, packet),
			_ => {}
		};

		let action = if self.should_close(now) {
			self.next_packet(now).map_or(Action::Close, Action::SendPacket)
		} else if self.should_update_statistics(now) {
			self.update_statistics(now);
			Action::UpdateStatistics(&self.stats)
		} else if let Some(packet) = self.next_packet(now) {
			Action::SendPacket(packet)
		} else if let Some(data) = self.next_data(now) {
			Action::ReleaseData(data)
		} else {
			Action::WaitForData(self.next_timer(now, true) - now)
		};

		self.debug(now, "action", &action);
		action
	}

	pub fn is_open(&self) -> bool {
		self.status.is_open()
	}

	pub fn settings(&self) -> &ConnectionSettings {
		&self.settings
	}

	/// The keys of whichever direction owns them.
	#[cfg(test)]
	pub(crate) fn stream_keys(&self) -> Option<&crate::protocol::encryption::stream::StreamEncryptionKeys> {
		self.sender.stream_keys().or(self.receiver.decryption.stream_keys())
	}

	/// Panics if the send or receive buffer escapes its own capacity or ordering.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		self.sender.assert_bounded();
		self.receiver.arq.assert_bounded();
	}

	/// How many more packets the receive buffer has room for.
	#[cfg(test)]
	pub(crate) fn receive_buffer_available(&self) -> usize {
		self.receiver.arq.buffer_available()
	}

	pub fn update_statistics(&mut self, now: Instant) {
		self.stats.elapsed_time = now - self.settings.socket_start_time;
		self.stats.tx_buffered_time = self.sender.tx_buffered_time();
		self.stats.tx_buffered_data = self.sender.tx_buffered_packets();
		self.stats.tx_buffered_bytes = self.sender.tx_buffered_bytes();

		self.stats.rx_acknowledged_time = self.receiver.rx_acknowledged_time();
	}

	pub fn next_packet(&mut self, now: Instant) -> Option<(Packet, SocketAddr)> {
		let p = self.output.pop_packet()?;
		self.stats.tx_all_packets += 1;
		self.stats.tx_all_bytes += u64::try_from(p.wire_size()).unwrap();

		// payload length + (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT)
		match &p {
			Packet::Data(d) => {
				self.stats.tx_data += 1;
				self.stats.tx_bytes += u64::try_from(d.wire_size()).unwrap();
			}
			Packet::Control(c) => match c.control_type {
				ControlTypes::Ack(ref a) => {
					self.stats.tx_ack += 1;
					if matches!(a, Acknowledgement::Lite(_)) {
						self.stats.tx_light_ack += 1;
					}
				}
				ControlTypes::Nak(_) => {
					self.stats.tx_nak += 1;
				}
				ControlTypes::Ack2(_) => {
					self.stats.tx_ack2 += 1;
				}
				_ => {}
			},
		}
		self.debug(now, "send", &p);
		Some((p, self.settings.remote))
	}

	pub fn next_data(&mut self, now: Instant) -> Option<(Instant, Bytes)> {
		if !self.is_open() {
			return None;
		}
		loop {
			let result = self.receiver.arq.pop_next_message(now);
			self.stats.record_receiver_drops(self.receiver.arq.permanent_drops());
			match result {
				Ok(Some(data)) => {
					self.debug(now, "output", &Media(&data));
					return Some(data);
				}
				Err(error) => {
					self.warn(now, "output", &error);
				}
				_ => return None,
			}
		}
	}

	/// When the connection next needs a turn: the earliest deadline it schedules, each from the
	/// state that arms it, so a quiet connection sleeps until something is due. A driver with no
	/// room for released data passes `releasing: false`, so a message waiting for that room
	/// doesn't wake it until then.
	pub fn next_timer(&self, now: Instant, releasing: bool) -> Instant {
		if !self.is_open() {
			return now;
		}
		let next_message = releasing
			.then(|| self.receiver.arq.next_message_release_time())
			.flatten();
		if let Some(deadline) = self.status.local_drain_deadline() {
			if self.receiver.is_drained() {
				return now;
			}
			return next_message.map_or(deadline, |release| release.min(deadline)).max(now);
		}
		let busy = self.sender.has_packets_to_send(now, self.status.sender_deadline());
		let deadlines = [
			Some(self.timers.next_peer_idle()),
			Some(self.timers.next_statistics()),
			Some(self.output.next_keepalive()),
			self.receiver.has_loss().then(|| self.timers.next_nak()),
			(self.receiver.arq.unacked_packet_count() > 0).then(|| self.timers.next_full_ack()),
			self.timers.next_snd(busy),
			// A due deadline makes the sender busy, so pacing then decides when it is served.
			(!busy).then(|| self.sender.next_deadline(now)).flatten(),
			next_message,
			self.status.next_check(
				now,
				self.sender.is_flushed(),
				self.receiver.is_drained(),
				self.output.is_empty(),
			),
		];
		deadlines
			.into_iter()
			.flatten()
			.min()
			.map_or(now, |deadline| deadline.max(now))
	}

	pub fn should_close(&mut self, now: Instant) -> bool {
		if !self.is_open() {
			true
		} else {
			self.check_timers(now);
			!self.is_open()
		}
	}

	/// Whether a statistics report is due, which a driver takes once with
	/// [`update_statistics`](Self::update_statistics). A report [`check_timers`](Self::check_timers)
	/// found due waits here until then.
	pub fn should_update_statistics(&mut self, now: Instant) -> bool {
		self.check_statistics(now);
		std::mem::take(&mut self.statistics_due)
	}

	fn check_statistics(&mut self, now: Instant) {
		if self.timers.check_statistics(now).is_some() {
			self.statistics_due = true;
		}
	}

	pub fn statistics(&self) -> &SocketStatistics {
		&self.stats
	}

	/// Run the timers due at `now` and return [`next_timer`](Self::next_timer) for a driver with
	/// room for released data; one without room asks `next_timer(now, false)` instead.
	pub fn check_timers(&mut self, now: Instant) -> Instant {
		if !self.is_open() {
			return now;
		}
		if self.timers.peer_idle_expired(now) && self.status.local_drain_deadline().is_none() {
			self.on_peer_idle_timeout(now);
		}
		if self.status.local_drain_deadline().is_some() {
			if self
				.status
				.check_receive_close_timeout(now, self.receiver.is_drained(), self.settings.local_sockid)
			{
				self.receiver().on_close_timeout();
			}
			return self.next_timer(now, true);
		}
		self.check_statistics(now);
		if self.timers.check_full_ack(now).is_some() {
			self.receiver().on_full_ack_event(now);
		}
		if self.timers.check_nak(now).is_some() {
			self.receiver().on_nak_event(now);
		}
		let busy = self.sender.has_packets_to_send(now, self.status.sender_deadline());
		if let Some(elapsed_periods) = self.timers.check_snd(now, busy) {
			self.sender().on_snd_event(now, elapsed_periods);
			if !self.is_open() {
				return now;
			}
			// Sending all it had idles the pacer now, so work queued before the next poll waits
			// out the period instead of finding credit for it.
			if !self.sender.has_packets_to_send(now, self.status.sender_deadline()) {
				self.timers.check_snd(now, false);
			}
		}

		if self
			.status
			.check_receive_close_timeout(now, self.receiver.is_drained(), self.settings.local_sockid)
		{
			self.receiver().on_close_timeout();
		}
		if self.status.check_sender_shutdown(
			now,
			self.sender.is_flushed(),
			self.receiver.is_drained(),
			self.output.is_empty(),
		) {
			self.output.send_control(now, ControlTypes::Shutdown);
		}

		self.output.ensure_alive(now);

		self.next_timer(now, true)
	}

	pub fn handle_data_input(&mut self, now: Instant, data: Option<(Instant, Bytes)>) {
		if !self.is_open() || self.status.local_drain_deadline().is_some() {
			return;
		}
		self.debug(now, "input", &data.as_ref().map(Media));
		match data {
			Some(_) if self.encrypted == Some(MediaDirection::Receive) => self.abort(now),
			Some(item) => {
				self.sender().handle_data(now, item);
			}
			None => {
				self.handle_data_stream_close(now);
			}
		}
	}

	pub fn handle_packet_input(&mut self, now: Instant, packet: ReceivePacketResult) {
		if !self.is_open() || self.status.local_drain_deadline().is_some() {
			return;
		}
		if self.timers.peer_idle_expired(now) {
			self.on_peer_idle_timeout(now);
			return;
		}
		self.debug(now, "packet", &packet);
		use ReceivePacketError::*;
		match packet {
			Ok(packet) => self.handle_packet(now, packet),
			Err(Io(error)) => self.handle_socket_close(now, error),
			Err(Parse(e)) => {
				self.stats.rx_parse_errors += 1;
				self.debug(now, "malformed packet", &e);
			}
		}
	}

	fn handle_data_stream_close(&mut self, now: Instant) {
		self.info(now, "closed data", &());
		self.status.on_data_stream_closed(now);
	}

	fn handle_socket_close(&mut self, now: Instant, error: io::Error) {
		self.warn(now, "closed socket", &error);
		self.status.on_socket_closed(now);
	}

	fn abort(&mut self, now: Instant) {
		self.output.shutdown(now);
		self.status.close();
	}

	pub fn on_peer_idle_timeout(&mut self, now: Instant) {
		self.output.shutdown(now);
		self.status.peer_idle(now);
	}

	fn handle_packet(&mut self, now: Instant, (packet, from): (Packet, SocketAddr)) {
		if from != self.settings.remote {
			self.unsolicited(now, "invalid address", &(packet, from));
			return;
		}

		// A caller still waiting for the conclusion response does not know our socket ID.
		if let Packet::Control(ControlPacket {
			dest_sockid: SocketId(0),
			control_type: ControlTypes::Handshake(request),
			..
		}) = &packet
			&& let Handshake::Listener(ControlTypes::Handshake(response)) = &self.handshake
			&& request.shake_type == ShakeType::Conclusion
			&& request.socket_id == self.settings.remote_sockid
			&& request.init_seq_num == self.settings.init_seq_num
			&& request.syn_cookie == response.syn_cookie
		{
			self.timers.peer_received(now);
			self.output.send_control(now, ControlTypes::Handshake(response.clone()));
			return;
		}

		if self.settings.local_sockid != packet.dest_sockid() {
			self.unsolicited(now, "invalid socket id", &(packet, from));
			return;
		}

		self.timers.peer_received(now);

		self.stats.rx_all_packets += 1;
		self.stats.rx_all_bytes += u64::try_from(packet.wire_size()).unwrap();
		match packet {
			Packet::Data(_) if self.encrypted == Some(MediaDirection::Send) => self.abort(now),
			Packet::Data(data) => {
				if self.receiver().handle_data_packet(now, data).is_err() {
					self.abort(now);
				}
			}
			Packet::Control(control) => self.handle_control_packet(now, control),
		}
	}

	fn handle_control_packet(&mut self, now: Instant, control: ControlPacket) {
		self.receiver().synchronize_clock(now, control.timestamp);

		use ControlTypes::*;
		match control.control_type {
			// sender-responsible packets
			Ack(ack) => self.sender().handle_ack_packet(now, ack),
			DropRequest { range, .. } => self.receiver().handle_drop_request(now, range),
			Handshake(_) => self.handle_handshake_packet(now),
			Nak(nak) => self.sender().handle_nak_packet(now, nak),
			// receiver-responsible
			Ack2(seq_num) => self.receiver().handle_ack2_packet(now, seq_num),
			// both
			Shutdown => self.status.handle_shutdown_packet(now, self.settings.local_sockid),
			// neither--this exists just to keep the connection alive
			KeepAlive => {}
			// libsrt sends a delay warning only to its file congestion controller, and a peer
			// error only when a file transfer fails, so live mode has nothing to do for either.
			CongestionWarning | PeerError(_) => self.unsolicited(now, "ignored control", &control),
			Srt(s) => self.handle_srt_control_packet(now, s),
		}
	}

	/// A listener repeats its response to a peer's handshake on an open connection.
	fn handle_handshake_packet(&mut self, now: Instant) {
		if let Handshake::Listener(control) = &self.handshake {
			self.output.send_control(now, control.clone());
		}
	}

	fn handle_srt_control_packet(&mut self, now: Instant, pack: SrtControlPacket) {
		use self::SrtControlPacket::*;
		match pack {
			HandshakeRequest(_) | HandshakeResponse(_) => self.unsolicited(now, "handshake", &pack),
			KeyRefreshRequest(_) if self.encrypted == Some(MediaDirection::Send) => {}
			KeyRefreshRequest(keying_material) => self.receiver().handle_key_refresh_request(now, *keying_material),
			KeyRefreshResponse(keying_material) => self.sender().handle_key_refresh_response(*keying_material),
			Reject | StreamId(_) => self.unsolicited(now, "unexpected SRT control", &pack),
		}
	}

	fn sender(&mut self) -> SenderContext<'_> {
		SenderContext::new(
			&mut self.status,
			&mut self.timers,
			&mut self.output,
			&mut self.stats,
			&mut self.sender,
		)
	}

	fn receiver(&mut self) -> ReceiverContext<'_> {
		ReceiverContext::new(&mut self.timers, &mut self.output, &mut self.stats, &mut self.receiver)
	}

	fn debug(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::debug!(
			elapsed = ?TimeSpan::from_interval(self.settings.socket_start_time, now),
			socket_id = ?self.settings.local_sockid,
			peer = %self.settings.remote,
			reason = tag,
			"{detail:?}"
		);
	}

	fn info(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::info!(
			elapsed = ?TimeSpan::from_interval(self.settings.socket_start_time, now),
			socket_id = ?self.settings.local_sockid,
			peer = %self.settings.remote,
			reason = tag,
			"{detail:?}"
		);
	}

	/// Count and ignore a packet the peer, or anyone spoofing it, had no business sending; at
	/// debug, since a sprayer would otherwise fill the log.
	fn unsolicited(&mut self, now: Instant, tag: &str, detail: &impl Debug) {
		self.stats.rx_unsolicited += 1;
		self.debug(now, tag, detail);
	}

	fn warn(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::warn!(
			elapsed = ?TimeSpan::from_interval(self.settings.socket_start_time, now),
			socket_id = ?self.settings.local_sockid,
			peer = %self.settings.remote,
			reason = tag,
			"{detail:?}"
		);
	}
}

#[cfg(test)]
mod test;
