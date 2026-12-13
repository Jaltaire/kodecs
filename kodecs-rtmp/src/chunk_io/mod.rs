/*!

This module contains structs for the serialization and deserialization of RTMP chunks, as described
in section 5.3 of the [official RTMP specification](https://web.archive.org/web/20210226234346/https://www.adobe.com/content/dam/acom/en/devnet/rtmp/pdf/rtmp_specification_1.0.pdf).

The RTMP chunk format is complicated, and heavily relies on information from previously sent and
received chunks.  Due to this it is important that every inbound RTMP chunk is deserialized in the
order it was received, and every outbound RTMP chunk is sent in the order it was received.  It
also means that a new `ChunkSerializer` or `ChunkDeserializer` cannot be introduced mid-stream, as
chances are it will cause errors (either locally or on the connected peer).

Inbound bytes that are part of RTMP chunks are deserialized into `MessagePayload`s.  These are data
structures that contain information about the RTMP message that the chunk contained, such as
timestamp, type id, the message stream id, etc...

Outbound RTMP message payloads are serialized into outbound `Packet`s.  These are a thin wrapper
around the bytes representing the RTMP chunk that was created, but also creates information on if
the packet is allowed to be dropped or not.  Video and Audio data can usually be marked as able
to be dropped in case bandwidth limitations are encountered between the client and the server.  Any
packet that is *not* marked as being able to be dropped should not be dropped, as that is a pretty
sure way to cause deserialization errors with the peer.

Inbound and outbound binary data relies on the [bytes crate](https://crates.io/crates/bytes) to
provide input and output buffers with minimal allocations.

## Examples

```
# use bytes::Bytes;
# use kodecs_rtmp::chunk_io::{ChunkSerializer, ChunkDeserializer};
# use kodecs_rtmp::messages::MessagePayload;
let mut input = MessagePayload::new();
input.type_id = 15;
input.data = Bytes::from_static(&[1, 2, 3, 4, 5, 6]);

let mut serializer = ChunkSerializer::new();
let packet = serializer.serialize(&input, false, false).unwrap();

let mut deserializer = ChunkDeserializer::new();
let output = deserializer.get_next_message(&packet.bytes).unwrap().unwrap();

assert_eq!(output, input);
```
*/

/// The largest chunk size in RTMP's 31-bit Set Chunk Size field.
pub(crate) const MAX_CHUNK_SIZE: u32 = 0x7fff_ffff;

mod chunk_header;
mod deserialization_errors;
mod deserializer;
mod serialization_errors;
mod serializer;

pub use self::deserialization_errors::ChunkDeserializationError;
pub use self::deserializer::ChunkDeserializer;
pub use self::serialization_errors::ChunkSerializationError;
pub use self::serializer::{ChunkSerializer, Packet};

#[cfg(test)]
mod test;
