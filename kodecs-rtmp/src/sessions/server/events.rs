use super::PublishMode;
use crate::sessions::FourCcSupport;
use crate::time::RtmpTimestamp;
use bytes::Bytes;

/// Represents where RTMP playback should start from
#[derive(PartialEq, Debug, Clone)]
pub enum PlayStartValue {
	/// Play the live stream for the stream key if one exists, else the recorded stream with a
	/// matching name. A start argument of -2, absent, or not otherwise understood.
	LiveOrRecorded,

	/// Only play live streams with the provided stream key (a start argument of -1).
	LiveOnly,

	/// Play the recorded stream for the stream key from this many seconds in (a start
	/// argument of 0 or more).
	StartTimeInSeconds(u32),
}

/// An event that a server session can raise
#[derive(Debug, PartialEq, Clone)]
pub enum ServerSessionEvent {
	/// The client is requesting a connection on the specified RTMP application name.
	/// Answer with [`ServerSession::accept_connect`](super::ServerSession::accept_connect) or
	/// [`ServerSession::reject_connect`](super::ServerSession::reject_connect).
	ConnectionRequested {
		/// The application name exactly as the `connect` command sent it. A trailing `/` is
		/// kept, so `rtmp://host/demo//cam` (app `demo/`) differs from `rtmp://host/demo/cam`
		/// (app `demo`).
		app_name: String,
		/// The URL the client dialed as it reported it in `tcUrl`, when it sent one.
		tc_url: Option<String>,
		/// The enhanced-RTMP `capsEx` capability bitmask the client advertised in its
		/// `connect` command object (0 if absent).
		caps_ex: u32,
		/// Video codecs the client can decode: `fourCcList` combined with the
		/// `videoFourCcInfoMap` entries that set the `CanDecode` bit.
		video_fourccs: FourCcSupport,
		/// Audio codecs the client can decode: `fourCcList` combined with the
		/// `audioFourCcInfoMap` entries that set the `CanDecode` bit.
		audio_fourccs: FourCcSupport,
	},

	/// The client is requesting the ability to publish on the specified stream key.
	/// Answer with [`ServerSession::accept_publish`](super::ServerSession::accept_publish) or
	/// [`ServerSession::reject_publish`](super::ServerSession::reject_publish). When the same
	/// input also withdraws the request, `PublishStreamFinished` follows it and the session is
	/// already `Completed`.
	PublishStreamRequested {
		/// The application name the connection was accepted for.
		app_name: String,
		/// The stream key the client named.
		stream_key: String,
		/// How the client asked to publish.
		mode: PublishMode,
	},

	/// The client is finished publishing on the specified stream key, or withdrew its publish
	/// request before the application answered it
	PublishStreamFinished {
		/// The application name the connection was accepted for.
		app_name: String,
		/// The stream key the client published on.
		stream_key: String,
	},

	/// The client sent a data message on the stream it publishes, such as
	/// `@setDataFrame("onMetaData", ...)`, `onCuePoint`, or `onCaptionInfo`. Read it with
	/// [`Values::decode`](crate::amf0::Values::decode). Type-15 data is never raised here; it
	/// is reported as `UnhandleableAmf0Data`.
	DataReceived {
		/// The application name the connection was accepted for.
		app_name: String,
		/// The stream key being published.
		stream_key: String,
		/// The type-18 message payload exactly as received, not validated as AMF0.
		data: Bytes,
		/// The message timestamp.
		timestamp: RtmpTimestamp,
	},

	/// Audio data was received from the client
	AudioDataReceived {
		/// The application name the connection was accepted for.
		app_name: String,
		/// The stream key being published.
		stream_key: String,
		/// The FLV audio tag body, unparsed.
		data: Bytes,
		/// The message timestamp.
		timestamp: RtmpTimestamp,
	},

	/// Video data received from the client
	VideoDataReceived {
		/// The application name the connection was accepted for.
		app_name: String,
		/// The stream key being published.
		stream_key: String,
		/// The FLV video tag body, unparsed.
		data: Bytes,
		/// The message timestamp.
		timestamp: RtmpTimestamp,
	},

	/// The client sent an Amf0 command that was not able to be handled
	UnhandleableAmf0Command {
		/// The command name.
		command_name: String,
		/// The command's transaction ID.
		transaction_id: f64,
	},

	/// The client sent a data message outside a stream it publishes, or a type-15 data
	/// message on any stream
	UnhandleableAmf0Data {},

	/// The client is requesting playback of the specified stream.
	/// Answer with [`ServerSession::accept_play`](super::ServerSession::accept_play) or
	/// [`ServerSession::reject_play`](super::ServerSession::reject_play). When the same input
	/// also withdraws the request, `PlayStreamFinished` follows it and the session is already
	/// `Completed`.
	PlayStreamRequested {
		/// The application name the connection was accepted for.
		app_name: String,
		/// The stream key the client named.
		stream_key: String,
		/// Where playback should start, from `play`'s start argument.
		start_at: PlayStartValue,
		/// How many seconds to play, or `None` to play until the stream ends.
		duration: Option<u32>,
		/// Whether the client asked to flush any previous playlist.
		reset: bool,
		/// The message stream ID the `play` command arrived on.
		stream_id: u32,
	},

	/// The client is finished with playback of the specified stream, or withdrew its play
	/// request before the application answered it
	PlayStreamFinished {
		/// The application name the connection was accepted for.
		app_name: String,
		/// The stream key the client played.
		stream_key: String,
	},

	/// The client has sent an acknowledgement that they have received the specified number of bytes
	AcknowledgementReceived {
		/// The client's received byte count, modulo 2^32.
		bytes_received: u32,
	},

	/// The client has responded to a ping request
	PingResponseReceived {
		/// The timestamp the ping request carried, echoed back.
		timestamp: RtmpTimestamp,
	},
}
