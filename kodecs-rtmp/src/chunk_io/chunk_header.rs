use crate::time::RtmpTimestamp;

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub(super) enum ChunkHeaderFormat {
	Full = 0,
	TimeDeltaWithoutMessageStreamId = 1,
	TimeDeltaOnly = 2,
	Empty = 3,
}

#[derive(Debug)]
pub(super) struct ChunkHeader {
	pub chunk_stream_id: u32,
	pub timestamp: RtmpTimestamp,
	pub timestamp_field: u32,
	pub message_length: u32,
	pub message_type_id: u8,
	pub message_stream_id: u32,
	pub can_be_dropped: bool,
}

impl ChunkHeader {
	pub(super) fn new() -> ChunkHeader {
		ChunkHeader {
			chunk_stream_id: 0,
			timestamp: RtmpTimestamp::new(0),
			timestamp_field: 0,
			message_length: 0,
			message_type_id: 0,
			message_stream_id: 0,
			can_be_dropped: false,
		}
	}
}
