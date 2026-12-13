use super::PublishMode;
use crate::sessions::FourCcSupport;
use crate::time::RtmpTimestamp;
use bytes::Bytes;

/// Represents where RTMP playback should start from
#[derive(PartialEq, Debug, Clone)]
pub enum PlayStartValue {
	/// If a live stream exists for the specified stream keyplay it, if not
	/// play the recorded stream with a matching name
	LiveOrRecorded,

	/// Only play live streams with the provided stream key
	LiveOnly,

	/// Play the recorded stream for the stream key at the specified start time
	StartTimeInSeconds(u32),
}

/// An event that a server session can raise
#[derive(Debug, PartialEq, Clone)]
pub enum ServerSessionEvent {
	/// The client is requesting a connection on the specified RTMP application name,
	/// exactly as the `connect` command sent it. A trailing `/` is kept, so
	/// `rtmp://host/demo//cam` (app `demo/`) differs from `rtmp://host/demo/cam` (app `demo`).
	/// `tc_url` is the URL the client dialed as it reported it in `tcUrl`, when it
	/// sent one. `caps_ex` is the enhanced-RTMP `capsEx` capability bitmask the
	/// client advertised in its `connect` command object (0 if absent). The FourCC
	/// support fields combine `fourCcList` with any per-kind `*FourCcInfoMap`
	/// entries that set the `CanDecode` bit.
	ConnectionRequested {
		app_name: String,
		tc_url: Option<String>,
		caps_ex: u32,
		video_fourccs: FourCcSupport,
		audio_fourccs: FourCcSupport,
	},

	/// The client is requesting the ability to publish on the specified stream key,
	PublishStreamRequested {
		app_name: String,
		stream_key: String,
		mode: PublishMode,
	},

	/// The client is finished publishing on the specified stream key
	PublishStreamFinished { app_name: String, stream_key: String },

	/// The client sent a data message on the stream it publishes, such as
	/// `@setDataFrame("onMetaData", ...)`, `onCuePoint`, or `onCaptionInfo`. `data` is
	/// the type-18 message payload exactly as received, not validated as AMF0. Type-15 data
	/// is never raised here; it is reported as `UnhandleableAmf0Data`.
	DataReceived {
		app_name: String,
		stream_key: String,
		data: Bytes,
		timestamp: RtmpTimestamp,
	},

	/// Audio data was received from the client
	AudioDataReceived {
		app_name: String,
		stream_key: String,
		data: Bytes,
		timestamp: RtmpTimestamp,
	},

	/// Video data received from the client
	VideoDataReceived {
		app_name: String,
		stream_key: String,
		data: Bytes,
		timestamp: RtmpTimestamp,
	},

	/// The client sent an Amf0 command that was not able to be handled
	UnhandleableAmf0Command { command_name: String, transaction_id: f64 },

	/// The client sent a data message outside a stream it publishes, or a type-15 data
	/// message on any stream
	UnhandleableAmf0Data {},

	/// The client is requesting playback of the specified stream
	PlayStreamRequested {
		app_name: String,
		stream_key: String,
		start_at: PlayStartValue,
		duration: Option<u32>,
		reset: bool,
		stream_id: u32,
	},

	/// The client is finished with playback of the specified stream
	PlayStreamFinished { app_name: String, stream_key: String },

	/// The client has sent an acknowledgement that they have received the specified number of bytes
	AcknowledgementReceived { bytes_received: u32 },

	/// The client has responded to a ping request
	PingResponseReceived { timestamp: RtmpTimestamp },
}
