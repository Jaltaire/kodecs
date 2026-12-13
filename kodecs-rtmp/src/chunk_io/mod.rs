/*!

RTMP chunk encoding and decoding, as described in section 5.3 of the
[RTMP specification](https://web.archive.org/web/20210226234346/https://www.adobe.com/content/dam/acom/en/devnet/rtmp/pdf/rtmp_specification_1.0.pdf).

Compressed headers refer to earlier chunks. Keep one [`ChunkDeserializer`] and one
[`ChunkSerializer`] per connection so each direction retains its own header history.

Feed incoming bytes in wire order to [`ChunkDeserializer::get_next_message`].
After each [`MessagePayload`](crate::messages::MessagePayload), call it again with
an empty slice until it returns `Ok(None)`. Apply a peer's `SetChunkSize` with
[`ChunkDeserializer::set_max_chunk_size`] before reading the next message.

Send outbound [`Packet`]s in serialization order. Under backpressure you may skip
a whole packet marked [`Packet::can_be_dropped`] before writing any of its bytes.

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
