use thiserror::Error;

/// An error deserializing RTMP chunks. Each one [`ChunkDeserializer::get_next_message`]
/// returns ends the connection: the deserializer refuses later input with
/// [`ChunkDeserializationError::Poisoned`].
///
/// [`ChunkDeserializer::get_next_message`]: super::ChunkDeserializer::get_next_message
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ChunkDeserializationError {
	/// The RTMP chunk format requires that RTMP chunks that are not type 0 utilize information
	/// from the previously received chunk on that same chunk stream id.  This error occurs when a
	/// non-0 chunk is received on a stream that has not received a type 0 chunk yet.
	#[error("Received chunk with non-zero chunk type on csid {csid} prior to receiving a type 0 chunk")]
	NoPreviousChunkOnStream {
		/// The chunk stream ID the chunk arrived on.
		csid: u32,
	},

	/// Chunk sizes must fit in 31 bits and be at least one byte.
	#[error("Requested an invalid max chunk size of {chunk_size}. Expected 1 through 2147483647")]
	InvalidMaxChunkSize {
		/// The rejected chunk size.
		chunk_size: usize,
	},

	/// The connection has exhausted its retained chunk-stream header slots.
	#[error("RTMP connection exceeded 256 chunk stream IDs")]
	ChunkStreamLimit,

	/// The connection has exhausted its aggregate message reservation budget.
	#[error("RTMP connection exceeded 64 MiB of incomplete message payloads")]
	AssemblyLimit,

	/// Undecoded input exceeds the connection's buffer budget.
	#[error("RTMP connection exceeded 64 MiB of undecoded input")]
	InputLimit,

	/// A continuation changed an incomplete message's metadata.
	#[error("RTMP chunk changed an incomplete message on csid {csid}")]
	InconsistentMessage {
		/// The chunk stream ID carrying the incomplete message.
		csid: u32,
	},

	/// An earlier error ended the connection, so the chunk stream can no longer be decoded.
	#[error("RTMP chunk stream failed earlier and cannot resume")]
	Poisoned,
}
