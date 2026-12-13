use crate::messages::MessageSerializationError;
use thiserror::Error;

/// An error serializing an RTMP message into RTMP chunks.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ChunkSerializationError {
	/// The RTMP specification states that a message cannot be more than 16,777,215 bytes, even
	/// when split across multiple RTMP chunks.  This error is returned if an RTMP message is passed
	/// in that is larger than this amount.
	#[error("The current message has a length of {size} bytes, which is over the allowed size of 16777215 bytes")]
	MessageTooLong {
		/// The message's payload length in bytes.
		size: usize,
	},

	/// The RTMP spec does not allow chunk sizes more than 2,147,483,647 (since it's encoded in only
	/// 31 bits of the SetChunkSize message), so this error occurs when a chunk size of zero or
	/// greater than this value is attempted to be set
	#[error("An invalid chunk size was specified.  Chunk size must be between 1 and 2147483647")]
	InvalidMaxChunkSize {
		/// The rejected chunk size.
		attempted_chunk_size: u32,
	},

	/// Occurs when an error is returned when trying to create a set chunk size message
	#[error("Failed to create SetChunkSize message: {0}")]
	SetChunkSizeMessageCreationFailure(#[from] MessageSerializationError),
}
