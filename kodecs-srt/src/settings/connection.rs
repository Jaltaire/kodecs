use std::time::Duration;

use crate::options::Validation;
use crate::{options, packet::Packet};

use super::*;

/// Validated handshake settings. Converting [`crate::options::SocketOptions`] returns
/// [`crate::options::OptionsError`] on an invalid value or combination.
#[derive(Debug, Clone)]
pub struct ConnInitSettings {
	pub(crate) send_latency: Duration,
	pub(crate) recv_latency: Duration,
	pub(crate) peer_idle_timeout: Duration,
	pub(crate) bandwidth: options::LiveBandwidthMode,
	pub(crate) statistics_interval: Duration,
	pub(crate) too_late_packet_drop: bool,
	/// Receive buffer size in packets
	pub(crate) recv_buffer_size: options::PacketCount,
	/// Size of the send buffer, in packets
	pub(crate) send_buffer_size: options::PacketCount,
	/// The MSS the handshake advertises: the largest IP packet, headers included, as libsrt's
	/// `SRTO_MSS`. The connection uses the smaller of its own and the peer's.
	pub(crate) max_segment_size: options::PacketSize,
	/// The largest payload this side puts in a data packet, if the MSS leaves room for it.
	pub(crate) max_payload_size: options::PacketSize,
	pub(crate) max_flow_size: options::PacketCount,
	/// The passphrase, if connections are encrypted.
	pub(crate) key_settings: Option<KeySettings>,
	pub(crate) key_refresh: KeyMaterialRefreshSettings,
}

impl Default for ConnInitSettings {
	fn default() -> Self {
		Self::try_from(options::SocketOptions::default()).expect("valid default options")
	}
}

impl TryFrom<options::SocketOptions> for ConnInitSettings {
	type Error = options::OptionsError;

	fn try_from(options: options::SocketOptions) -> Result<Self, Self::Error> {
		options.is_valid()?;
		let refresh = &options.encryption.km_refresh;
		let invalid = || options::OptionsError::KeyMaterialRefresh(refresh.period, refresh.pre_announcement_period);
		let period = usize::try_from(refresh.period.0).map_err(|_| invalid())?;
		let announce = usize::try_from(refresh.pre_announcement_period.0).map_err(|_| invalid())?;
		Ok(Self {
			send_latency: options.sender.peer_latency,
			recv_latency: options.receiver.latency,
			peer_idle_timeout: options.session.peer_idle_timeout,
			bandwidth: options.sender.bandwidth,
			statistics_interval: options.session.statistics_interval,
			recv_buffer_size: options.receiver.buffer_size / (options.session.max_segment_size - Packet::HEADER_SIZE),
			send_buffer_size: options.sender.buffer_size / (options.session.max_segment_size - Packet::HEADER_SIZE),
			max_segment_size: options.session.max_segment_size,
			max_payload_size: options.sender.max_payload_size,
			max_flow_size: options.sender.flow_control_window_size,
			too_late_packet_drop: options.receiver.too_late_packet_drop,
			key_settings: options.encryption.passphrase.clone().map(|passphrase| KeySettings {
				key_size: options.encryption.key_size,
				direction: options.encryption.direction,
				passphrase,
			}),
			key_refresh: KeyMaterialRefreshSettings::new(period, announce).map_err(|_| invalid())?,
		})
	}
}
