/// Configuration options that govern how a RTMP client session should operate
#[derive(Clone)]
pub struct ClientSessionConfig {
	/// The `flashVer` property sent in the `connect` request.
	pub flash_version: String,
	/// The playback buffer length in milliseconds the client announces before `play`.
	pub playback_buffer_length_ms: u32,
	/// The acknowledgement window in bytes announced once the server accepts the
	/// connection, unless the server's bandwidth limit already set one.
	pub window_ack_size: u32,
	/// The outbound chunk size in bytes, applied once the server accepts the connection.
	pub chunk_size: u32,
	/// The `tcUrl` property sent in the `connect` request, which some servers require.
	pub tc_url: Option<String>,
}

impl Default for ClientSessionConfig {
	fn default() -> Self {
		Self::new()
	}
}

impl ClientSessionConfig {
	/// Creates a new configuration object with default values
	pub fn new() -> ClientSessionConfig {
		ClientSessionConfig {
			flash_version: "WIN 23,0,0,207".to_string(),
			playback_buffer_length_ms: 2_000,
			window_ack_size: 2_500_000,
			chunk_size: 4096,
			tc_url: None,
		}
	}
}
