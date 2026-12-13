use crate::sessions::{FourCcSupport, StreamMetadata};
use crate::time::RtmpTimestamp;
use bytes::Bytes;

/// Events that can be raised by the client session so that custom business logic can be written
/// to react to it
#[derive(PartialEq, Debug)]
pub enum ClientSessionEvent {
	/// The server accepted the connection and may have advertised Enhanced RTMP capabilities.
	ConnectionRequestAccepted {
		/// The server's `capsEx` bitmask, or 0 when absent or non-numeric.
		caps_ex: u32,
		/// Video codecs the server can decode or forward. `None` means unadvertised.
		///
		/// The legacy `fourCcList` supplies video support when the video info map is absent.
		video_fourccs: Option<FourCcSupport>,
		/// Audio codecs the server can decode or forward. `None` means unadvertised.
		audio_fourccs: Option<FourCcSupport>,
	},

	/// The server has rejected the connection request
	ConnectionRequestRejected {
		/// The status object's `code`, such as `NetConnection.Connect.Rejected`, or empty
		/// when absent.
		code: String,
		/// The status object's `description`, or empty when absent.
		description: String,
	},

	/// The server has accepted our request to play video back from a stream key
	PlaybackRequestAccepted,

	/// The server has accepted our request to publish video
	PublishRequestAccepted,

	/// The server rejected our request to play a stream key: with `_error` to its
	/// `createStream`, leaving the session `Connected` (a server allowing one stream per
	/// connection refuses every later one too, so reconnect to request again), or with `_error` or an error-level
	/// `onStatus` on the requested stream, which the session deletes, returning to `Connected`.
	PlaybackRequestRejected {
		/// The status object's `code`, such as `NetStream.Play.StreamNotFound`, or empty
		/// when absent.
		code: String,
		/// The status object's `description`, or empty when absent.
		description: String,
	},

	/// The server rejected our request to publish: with `_error` to its `createStream`,
	/// leaving the session `Connected` (a server allowing one stream per connection refuses
	/// every later one too, so reconnect to request again), or with `_error` or an error-level `onStatus` on the
	/// requested stream, which the session deletes, returning to `Connected`.
	PublishRequestRejected {
		/// The status object's `code`, such as `NetStream.Publish.BadName`, or empty
		/// when absent.
		code: String,
		/// The status object's `description`, or empty when absent.
		description: String,
	},

	/// The server sent `NetStream.Play.Complete`, as an `onStatus` command or an `onPlayStatus`
	/// data message, on the stream we are playing, so the session deletes that stream and
	/// returns to `Connected`.
	PlaybackFinished,

	/// The server has sent over new metadata for the stream
	StreamMetadataReceived {
		/// The metadata the `onMetaData` message set.
		metadata: StreamMetadata,
	},

	/// The server has sent over video data for the stream
	VideoDataReceived {
		/// The message timestamp.
		timestamp: RtmpTimestamp,
		/// The FLV video tag body, unparsed.
		data: Bytes,
	},

	/// The server has sent over audio data for the stream
	AudioDataReceived {
		/// The message timestamp.
		timestamp: RtmpTimestamp,
		/// The FLV audio tag body, unparsed.
		data: Bytes,
	},

	/// The server sent an Amf0 command that was not able to be handled
	UnhandleableAmf0Command {
		/// The command name.
		command_name: String,
		/// The command's transaction ID.
		transaction_id: f64,
	},

	/// The server sent a data message the session doesn't recognize, such as `onCuePoint` or an
	/// `onPlayStatus` other than playback completion, or one that does not decode as AMF0
	UnhandleableAmf0Data {},

	/// The server sent us a result to a transaction that we don't know about
	UnknownTransactionResultReceived {
		/// The `_result` or `_error`'s transaction ID.
		transaction_id: f64,
	},

	/// The server sent an `onStatus` message with a `code` property that we don't know
	/// how to handle, or one whose `level` was `error`, a start code included, other than
	/// the rejection of a pending play or publish.
	UnhandleableOnStatusCode {
		/// The status object's `code`.
		code: String,
		/// Whether its `level` was `error`.
		error: bool,
	},

	/// The server has sent an acknowledgement that they have received the specified number of bytes
	AcknowledgementReceived {
		/// The server's received byte count, modulo 2^32.
		bytes_received: u32,
	},

	/// The server has responded to a ping request
	PingResponseReceived {
		/// The timestamp the ping request carried, echoed back.
		timestamp: RtmpTimestamp,
	},
}
