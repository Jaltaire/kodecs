/// The configuration options that govern how a RTMP server session should operate
#[derive(Clone)]
pub struct ServerSessionConfig {
	/// The `fmsVer` property sent in the connect `_result`.
	pub fms_version: String,
	/// The outbound chunk size in bytes, applied as the session starts.
	pub chunk_size: u32,
	/// The window size in bytes of the Set Peer Bandwidth message sent as the session starts.
	pub peer_bandwidth: u32,
	/// The acknowledgement window in bytes announced as the session starts.
	pub window_ack_size: u32,
	/// Whether to send an `onBWDone` command as the session starts, which some clients
	/// wait for.
	pub send_on_bw_done_message_on_start: bool,
}

impl Default for ServerSessionConfig {
	fn default() -> Self {
		Self::new()
	}
}

impl ServerSessionConfig {
	/// Creates a new server session config with overridable defaults
	pub fn new() -> ServerSessionConfig {
		ServerSessionConfig {
			fms_version: "FMS/3,0,1,1233".to_string(),
			peer_bandwidth: 2_500_000,
			window_ack_size: 1_073_741_824,
			chunk_size: 4096,
			send_on_bw_done_message_on_start: true,
		}
	}
}
