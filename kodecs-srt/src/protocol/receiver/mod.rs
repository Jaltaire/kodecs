mod arq;
mod buffer;
mod history;
mod time;

use std::{ops::RangeInclusive, time::Duration};

use crate::Instant;

use arq::AutomaticRepeatRequestAlgorithm;

use crate::{
	connection::ConnectionSettings,
	packet::*,
	protocol::{
		encryption::{Decryption, DecryptionError},
		output::Output,
		time::{Rtt, Timers},
	},
	settings::CipherSettings,
	statistics::SocketStatistics,
};

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DataPacketError {
	SequenceDiscrepancy,
	// "Dropping packet {}, receive buffer full"
	BufferFull {
		seq_number: SeqNumber,
		buffer_size: usize,
	},
	// "Packet received too far in the future for configured receive buffer size. Discarding packet (buffer would need to be {} packets larger)"
	PacketTooEarly {
		seq_number: SeqNumber,
		buffer_available: usize,
		buffer_required: usize,
	},
	// "Too-late packet {} was received, discarding"
	PacketTooLate {
		seq_number: SeqNumber,
		seq_number_0: SeqNumber,
	},
	// "Duplicate packet {}"
	DiscardedDuplicate {
		seq_number: SeqNumber,
	},
	DecryptionError(DecryptionError),
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DataPacketAction {
	Received { lrsn: SeqNumber, recovered: bool },
	ReceivedWithLoss(CompressedLossList),
	ReceivedWithLightAck { light_ack: SeqNumber, recovered: bool },
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Receiver {
	pub arq: AutomaticRepeatRequestAlgorithm,
	pub decryption: Decryption,
	max_payload_size: usize,
}

impl Receiver {
	pub(crate) fn new(settings: &ConnectionSettings, cipher: Option<CipherSettings>) -> Self {
		let max_payload_size = usize::try_from(settings.max_recv_payload_size.0).unwrap_or(usize::MAX);
		Self {
			arq: AutomaticRepeatRequestAlgorithm::with_link(
				settings.socket_start_time,
				settings.recv_tsbpd_latency,
				settings.too_late_packet_drop,
				settings.init_seq_num,
				settings.recv_buffer_size,
				Rtt::initial(settings.rtt),
				// A NAK's header matches a data packet's, so its loss list gets a payload's bytes in
				// 32-bit words.
				max_payload_size / 4,
			),
			decryption: Decryption::new(cipher),
			max_payload_size,
		}
	}

	/// Whether every received packet has been released to the application.
	pub(crate) fn is_drained(&self) -> bool {
		self.arq.is_drained()
	}

	pub(crate) fn has_loss(&self) -> bool {
		self.arq.has_loss()
	}

	pub(crate) fn rx_acknowledged_time(&self) -> Duration {
		self.arq.rx_acknowledged_time()
	}
}

pub(crate) struct ReceiverContext<'a> {
	timers: &'a mut Timers,
	output: &'a mut Output,
	stats: &'a mut SocketStatistics,
	receiver: &'a mut Receiver,
}

impl<'a> ReceiverContext<'a> {
	pub(crate) fn new(
		timers: &'a mut Timers,
		output: &'a mut Output,
		stats: &'a mut SocketStatistics,
		receiver: &'a mut Receiver,
	) -> Self {
		Self {
			timers,
			stats,
			output,
			receiver,
		}
	}

	pub(crate) fn synchronize_clock(&mut self, now: Instant, ts: TimeStamp) {
		if self.receiver.arq.synchronize_clock(now, ts).is_some() {
			self.stats.rx_clock_adjustments += 1;
		}
	}

	pub(crate) fn handle_data_packet(&mut self, now: Instant, data: DataPacket) -> Result<(), DataPacketError> {
		use Acknowledgement::*;
		use ControlTypes::*;
		let bytes = data.wire_size() as u64;
		self.stats.rx_data += 1;
		self.stats.rx_bytes += bytes;

		if data.retransmitted {
			self.stats.rx_retransmit_data += 1;
		}
		// Each buffer slot is sized for a negotiated payload, so a larger one never gets one.
		if data.payload.len() > self.receiver.max_payload_size {
			self.stats.rx_rejected_data += 1;
			self.stats.rx_rejected_bytes += bytes;
			return Ok(());
		}
		let mut data = data;
		let data = match self.receiver.decryption.decrypt(&mut data) {
			Ok(decrypted) => {
				if decrypted > 0 {
					self.stats.rx_decrypted_data += 1;
				}
				self.receiver.arq.handle_data_packet(now, data)
			}
			Err(e) => Err(DataPacketError::DecryptionError(e)),
		};

		match data {
			Ok(action) => {
				self.stats.rx_unique_data += 1;
				self.stats.rx_unique_bytes += bytes;

				use DataPacketAction::*;
				match action {
					ReceivedWithLoss(loss_list) => {
						let lost = loss_list
							.iter_ranges()
							.map(|(first, last)| u64::from(last - first) + 1)
							.sum::<u64>();
						self.stats.rx_loss_data += lost;
						// The lost packets' size is unknown, so estimate it from the mean so far.
						let mean = self.stats.rx_unique_bytes / self.stats.rx_unique_data.max(1);
						self.stats.rx_loss_bytes += lost * mean;
						self.output.send_control(now, Nak(loss_list));
					}
					ReceivedWithLightAck { light_ack, .. } => {
						self.output.send_control(now, Ack(Lite(light_ack)));
					}
					_ => {}
				}
			}
			Err(e) => {
				use DataPacketError::*;
				match e {
					SequenceDiscrepancy | BufferFull { .. } | PacketTooEarly { .. } => {
						self.stats.rx_rejected_data += 1;
						self.stats.rx_rejected_bytes += bytes;
						if e == SequenceDiscrepancy {
							return Err(e);
						}
					}
					PacketTooLate { .. } => self.stats.rx_belated_data += 1,
					DecryptionError(_) => {
						self.stats.rx_decrypt_errors += 1;
						self.stats.rx_decrypt_error_bytes += bytes;
					}
					DiscardedDuplicate { .. } => {}
				}
			}
		}
		Ok(())
	}

	pub(crate) fn handle_ack2_packet(&mut self, now: Instant, seq_num: FullAckSeqNumber) {
		self.stats.rx_ack2 += 1;
		let rtt = self.receiver.arq.handle_ack2_packet(now, seq_num);
		if let Some(rtt) = rtt {
			self.timers.update_rtt(rtt);
		} else {
			self.stats.rx_ack2_errors += 1;
		}
	}

	pub(crate) fn handle_drop_request(&mut self, now: Instant, drop: RangeInclusive<SeqNumber>) {
		let range = *drop.start()..*drop.end() + 1;
		self.receiver.arq.handle_drop_request(now, range);
		self.stats.record_receiver_drops(self.receiver.arq.permanent_drops());
	}

	pub(crate) fn on_full_ack_event(&mut self, now: Instant) {
		if let Some(ack) = self.receiver.arq.on_full_ack_event(now) {
			// Pack the ACK packet with RTT, RTT Variance, and flow window size (available
			// receiver buffer size).
			self.output.send_control(now, ControlTypes::Ack(ack));
		}
	}

	pub(crate) fn on_nak_event(&mut self, now: Instant) {
		if let Some(loss_list) = self.receiver.arq.on_nak_event(now) {
			self.output.send_control(now, ControlTypes::Nak(loss_list));
		}
	}

	/// Takes the peer's new keys and acknowledges them. Keys that fail to unwrap go
	/// unacknowledged, so the peer keeps announcing them.
	pub(crate) fn handle_key_refresh_request(&mut self, now: Instant, keying_material: KeyingMaterialMessage) {
		if let Ok(response) = self.receiver.decryption.refresh_key_material(keying_material) {
			self.output.send_control(
				now,
				ControlTypes::Srt(SrtControlPacket::KeyRefreshResponse(Box::new(response))),
			);
		}
	}

	pub(crate) fn on_close_timeout(&mut self) {
		self.receiver.arq.clear()
	}
}
