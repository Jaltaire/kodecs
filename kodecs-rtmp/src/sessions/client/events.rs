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
	ConnectionRequestRejected { code: String, description: String },

	/// The server has accepted our request to play video back from a stream key
	PlaybackRequestAccepted,

	/// The server has accepted our request to publish video
	PublishRequestAccepted,

	/// The server rejected our request to play a stream key, with `_error` or an error-level
	/// `onStatus` on the requested stream. The session deletes that stream and returns to
	/// `Connected`.
	PlaybackRequestRejected { code: String, description: String },

	/// The server rejected our request to publish, with `_error` or an error-level `onStatus`
	/// on the requested stream. The session deletes that stream and returns to `Connected`.
	PublishRequestRejected { code: String, description: String },

	/// The server has sent over new metadata for the stream
	StreamMetadataReceived { metadata: StreamMetadata },

	/// The server has sent over video data for the stream
	VideoDataReceived { timestamp: RtmpTimestamp, data: Bytes },

	/// The server has sent over audio data for the stream
	AudioDataReceived { timestamp: RtmpTimestamp, data: Bytes },

	/// The server sent an Amf0 command that was not able to be handled
	UnhandleableAmf0Command { command_name: String, transaction_id: f64 },

	/// The server sent a data message that isn't stream metadata, such as `onCuePoint`, or
	/// one that does not decode as AMF0
	UnhandleableAmf0Data {},

	/// The server sent us a result to a transaction that we don't know about
	UnknownTransactionResultReceived { transaction_id: f64 },

	/// The server sent an `onStatus` message with a `code` property that we don't know
	/// how to handle, or one whose `level` was `error`, a start code included, other than
	/// the rejection of a pending play or publish. `error` is whether its `level` was `error`.
	UnhandleableOnStatusCode { code: String, error: bool },

	/// The server has sent an acknowledgement that they have received the specified number of bytes
	AcknowledgementReceived { bytes_received: u32 },

	/// The server has responded to a ping request
	PingResponseReceived { timestamp: RtmpTimestamp },
}
