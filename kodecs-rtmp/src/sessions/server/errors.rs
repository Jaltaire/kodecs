use crate::sessions::CodecError;
use thiserror::Error;

/// An error processing an RTMP server session.
///
/// [`ServerSession::handle_input`](super::ServerSession::handle_input) consumes the session,
/// so an error from it ends the connection.
#[derive(Debug, Error)]
pub enum ServerSessionError {
	/// A connection may request one app for its entire lifetime.
	#[error("connect was already requested")]
	RepeatedConnect,

	/// A chunk or message could not be decoded or encoded.
	#[error(transparent)]
	Codec(#[from] CodecError),

	/// A connection request was made without a valid RTMP app name
	#[error("The connection request did not have a non-empty RTMP app name")]
	NoAppNameForConnectionRequest,
}
