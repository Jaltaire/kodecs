# [M] Fix kodecs-rtmp DoS, wire-protocol bugs, and add property tests

## Goal

Fix `kodecs-rtmp`'s hostile-input DoS and wire-protocol bugs while keeping
`ServerSessionEvent` non-breaking, add `proptest` round-trip and differential
coverage for the chunk codec and AMF0 views, and make handshake RNG injectable
for deterministic fuzzing and simulation.

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Keep `ServerSessionEvent` media variants non-breaking (rejected: breaking
  `ServerSessionEvent` to drop per-packet `app_name`/`stream_key` `String`
  clones, which would churn `moq-dev/moq` for a small clone).

Implementation:

- **DoS and hot-path chunk codec fixes**:
  - Stop preallocating the full peer-declared 24-bit `message_length` (up to
    16 MiB on the first 128-byte chunk) in
    `kodecs-rtmp/src/chunk_io/deserializer.rs`: grow incrementally (e.g.
    `min(length, max_chunk_size)`) while preserving `MAX_ASSEMBLY_BYTES`
    accounting.
  - Fast-path single-chunk messages via `self.buffer.split_to(length).freeze()`
    without allocating or copying into `Assembly`.
  - Preallocate `ChunkSerializer::serialize` output, replace its 5-entry
    `HashMap` with `[Option<ChunkHeader>; 5]`, fix continuation chunk types
    when `force_uncompressed == true`, and avoid truncating `message.data.len()`
    as `u32` in `MessageTooLong`.
  - Guard `WindowAcknowledgement { size: 0 }` in
    `kodecs-rtmp/src/sessions/connection.rs` so it does not emit an
    `Acknowledgement` on every `handle_input` call.
  - Bound peer FourCC list/map sizes in `kodecs-rtmp/src/sessions/capabilities.rs`,
    check `is_finite()` before `as u32` (preventing `f64::INFINITY` from
    setting every capability bit), and stop treating arbitrary 4-byte object
    keys as FourCCs.
- **Wire-protocol correctness**:
  - Decode any non-zero AMF0 boolean byte as `true` per AMF0 §2.3
    (`kodecs-rtmp/src/amf0/deserialization.rs`).
  - Keep leading-zero stripping in `MessagePayload::amf0()` reserved for
    type 17 (sessions already report type-15 AMF3 data as unhandleable, so
    AMF3 bytes are not silently relayed as AMF0).
  - Send `StreamBegin` on `message_stream_id = 0` per RTMP §6.2 and before
    `NetStream.Play.Reset` (`kodecs-rtmp/src/sessions/server/mod.rs`).
  - Read `closeStream`'s stream ID from the chunk header's `message_stream_id`
    instead of AMF0 arguments, use `"level": "error"` in `create_error_packet`,
    and reject empty `app` strings as the error message states.
  - Fix `ClientSession` bugs: handle `onStatus(level: "error")` and
    `SetPeerBandwidth`, transition back to `Connected` on `_error` from
    `PublishRequested`/`PlayRequested`, reject non-integer/NaN transaction or
    stream IDs, and fix duplicate `NetStream.Play.Start` parity.
  - Accept extended timestamps `< 0xFFFFFF` in `ChunkDeserializer` and poison
    instead of silently resetting on error; check P0 version before running
    RNG/HMAC in `Handshake<Initial>` and fill all random bytes of P1
    (`8..1536`).
- **Verification**:
  - Allow deterministic RNG injection in `Handshake` for reproducible tests and
    fuzzing.
  - Add `proptest` suites for: chunk serializer/deserializer round-trip across
    interleaved CSIDs, `SetChunkSize` changes, timestamp wraps, and arbitrary
    TCP splits; borrowed `amf0::Values` vs owned `Amf0Value` differential
    equality + zero-allocation check.
  - Enable `#![warn(unreachable_pub, unnameable_types)]` matching `kodecs-srt`.
