use crate::sessions::CodecError;
use thiserror::Error;

/// An error processing an RTMP client session.
///
/// [`ClientSession::handle_input`](super::ClientSession::handle_input) consumes the session,
/// so an error from it ends the connection.
#[derive(Debug, Error)]
pub enum ClientSessionError {
	/// A chunk or message could not be decoded or encoded.
	#[error(transparent)]
	Codec(#[from] CodecError),

	/// Encountered if a server message arrives while the client session is not in a valid state for it.
	#[error("The message could not be handled while the session is in the {current_state} state")]
	SessionInInvalidState {
		/// The name of the state the session was in.
		current_state: &'static str,
	},

	/// A publish or play request is already waiting for the server's `createStream` answer.
	/// Request again once the session is back in `Connected`.
	#[error("A stream request is already pending")]
	StreamAlreadyRequested,

	/// A response to a `createStream` request should have a numeric as the first parameter
	/// in the additional values property of the amf0 command.  This error is thrown if this is
	/// not present.  Without a stream ID we have no way to know what stream to communicate with
	/// for playback/publishing messages.
	#[error("The server sent a create stream success result without a stream id")]
	CreateStreamResponseHadNoStreamNumber,

	/// When the server sends an `onStatus` message, it is expected that the additional arguments
	/// contains a single value representing an amf0 object.  This is required because the object
	/// should have a `code` property that says the type of operation the status is for.
	#[error("The server sent an onStatus message with invalid arguments")]
	InvalidOnStatusArguments,
}
