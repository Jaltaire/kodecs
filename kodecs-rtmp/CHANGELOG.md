# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `Handshake::with_seed` derives the handshake's random packet bytes from a seed, so tests,
  fuzz targets, and simulations replay the same packets.
- `peer_bandwidth()` on both sessions reports the peer's Set Peer Bandwidth limit in effect,
  which a transport can honor against the acknowledgement events.

### Changed

- **Breaking:** a playing client that receives `NetStream.Play.Complete` on its stream, as
  an `onStatus` command or an `onPlayStatus` data message, deletes the stream, returns to
  `Connected`, and raises the new `ClientSessionEvent::PlaybackFinished`, where it raised
  `UnhandleableOnStatusCode` or `UnhandleableAmf0Data` respectively and kept playing. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** a client whose `createStream` the server refuses, as a server allowing one
  stream per connection does for a second, raises `PublishRequestRejected` or
  `PlaybackRequestRejected` and stays `Connected`, where `handle_input` failed with the
  removed `ClientSessionError::CreateStreamFailed`.
- **Breaking:** a server whose client closes or deletes the stream before the application
  answers its `publish` or `play` moves to `Completed` and raises `PublishStreamFinished` or
  `PlayStreamFinished`, where it answered `_error` and kept the request open for the
  application to accept. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** a connected client refuses a second `request_publishing` or
  `request_playback` with the new `ClientSessionError::StreamAlreadyRequested` while the first
  awaits its `createStream` answer, whose arrival would otherwise orphan the second.
- A client that stops playing or publishing keeps its session when the server's `onStatus`,
  script data, or media for that stream arrives afterwards: it drops them silently, where it
  used to fail with `SessionInInvalidState` or raise `UnhandleableOnStatusCode` or
  `UnhandleableAmf0Data`. Messages on a stream it never created still fail.
- **Breaking:** after `get_next_message` returns an error, `ChunkDeserializer` refuses all later input with
  `ChunkDeserializationError::Poisoned` instead of silently restarting mid-stream.
  `ChunkDeserializationError` and `ChunkSerializationError` are `#[non_exhaustive]`, and
  `ChunkSerializationError::MessageTooLong::size` is a `usize`. See [MIGRATE.md](MIGRATE.md).
- `ChunkDeserializer` grows a message's buffer as its chunks arrive instead of reserving
  the peer-declared length up front, and hands out a single-chunk message without copying it.
  `ChunkSerializer` preallocates its output.
- `ChunkSerializer` sends a message's continuation chunks as type 3 even when its first
  chunk is forced uncompressed.
- A server sends `StreamBegin` on message stream 0, and before `NetStream.Play.Reset` when
  accepting playback. Its `_error` status objects carry `level: "error"`. It refuses a
  connect with an empty `app`, and closes a stream on `closeStream` by the message stream
  it arrives on rather than its arguments.
- A client returns to `Connected`, deleting the stream, with `PublishRequestRejected` or
  `PlaybackRequestRejected` when the server refuses a request with a transaction-0 `_error`
  or an error-level `onStatus` on the requested stream, and ignores a repeated
  `NetStream.Play.Start`. Transaction and stream IDs that are not exact integers
  match no request.
- Both sessions answer Set Peer Bandwidth with a Window Acknowledgement Size when the limit
  changes the window, per RTMP 5.4.5, and a client keeps such a window when the connect
  result arrives instead of announcing its configured one. A zero acknowledgement window no
  longer acknowledges every read.
- Enhanced RTMP FourCC advertisements longer than 64 entries are ignored, capability masks
  must be exact integers (so infinity no longer sets every bit), and the keys of an object
  `fourCcList` are no longer read as FourCCs.
- AMF0 decodes any nonzero boolean byte as `true` (AMF0 2.3).
- `ChunkDeserializer` accepts extended timestamp deltas below the 24-bit marker.

### Removed

- **Breaking:** `ChunkDeserializationError::InvalidExtendedTimestamp`; such deltas now
  decode.

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-rtmp-v0.3.0...kodecs-rtmp-v0.3.1) - 2026-12-13

### Fixed

- *(kodecs-rtmp)* tolerate undecodable RTMP data messages ([#236](https://github.com/moq-dev/kodecs/pull/236))

### Changed

- `ServerSession` raises type-18 data messages on the publishing stream as `DataReceived` with
  the payload as received, no longer validated as AMF0, so script data with markers the decoder
  cannot parse (such as Date or LongString) no longer ends the session. `DataReceived` keeps its
  signature but no longer carries type-15 data: every type-15 payload raises
  `UnhandleableAmf0Data`, because an AMF0 decode cannot tell it from AMF3.
- `ClientSession` raises `UnhandleableAmf0Data` for a type-15 or type-18 data message that does
  not decode as AMF0, instead of ending the session. Undecodable commands (types 17 and 20)
  still end either session ([#193](https://github.com/moq-dev/kodecs/issues/193)).

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-rtmp-v0.2.3...kodecs-rtmp-v0.3.0) - 2026-12-07

### Other

- [**breaking**] move state machines to typestate and deduplicate shared patterns ([#199](https://github.com/moq-dev/kodecs/pull/199))

### Changed

- **Breaking:** `Handshake`, `ClientSession`, and `ServerSession` take a state type parameter, and
  calls that change the state consume the value. `process_bytes` returns `HandshakeStep`, and
  `handle_input` returns the session as `ClientSessionAny` or `ServerSessionAny`. Calls made in
  the wrong state no longer compile. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** a server answers requests with `accept_connect` / `reject_connect`,
  `accept_publish` / `reject_publish`, and `accept_play` / `reject_play` in place of
  `accept_request` and `reject_request`, and the request events lose `request_id`. Playback
  calls drop their `stream_id` argument.

### Removed

- **Breaking:** `HandshakeProcessResult`, the `ClientState` enum (now a marker trait),
  `HandshakeError::{HandshakeAlreadyCompleted, UnknownPacket1Format}`,
  `ClientSessionError::{CantConnectWhileAlreadyConnected, NoKnownActiveStreamIdWhenRequired}`,
  and `ServerSessionError::{InvalidRequestId, ActionAttemptedOnInactiveStream}`.

## [0.2.3](https://github.com/moq-dev/kodecs/compare/kodecs-rtmp-v0.2.2...kodecs-rtmp-v0.2.3) - 2026-12-06

### Other

- Fix the Nightly's reference import, swole version clash, and Kani memory ([#154](https://github.com/moq-dev/kodecs/pull/154))
- Cut dead code and port-bringup tests from kodecs-opus and kodecs-rtmp ([#157](https://github.com/moq-dev/kodecs/pull/157))

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-rtmp-v0.2.1...kodecs-rtmp-v0.2.2) - 2026-12-05

### Fixed

- *(kodecs-rtmp)* build on rind 0.5 ([#162](https://github.com/moq-dev/kodecs/pull/162))

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-rtmp-v0.2.0...kodecs-rtmp-v0.2.1) - 2026-12-05

### Other

- Check every fork's upstream, and fold the vendor syncs into one quest ([#140](https://github.com/moq-dev/kodecs/pull/140))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-rtmp-v0.1.0...kodecs-rtmp-v0.2.0) - 2026-12-03

### Added

- *(kodecs-rtmp)* fuzz the handshake and sessions with a peer's bytes
- *(kodecs-rtmp)* [**breaking**] type user-control event payloads
- *(kodecs-rtmp)* [**breaking**] take elapsed time from callers
- *(kodecs-rtmp)* [**breaking**] raise every publishing-stream data message with its bytes

### Fixed

- *(rtmp)* serialize playback startup packets in send order
- *(kodecs-rtmp)* ship the session fuzz captures in the published crate
- *(kodecs-rtmp)* [**breaking**] compare timestamps with cmp_adjacent
- *(fuzz)* run cargo-fuzz from a pinned Nix shell
- *(kodecs-h264)* convert frame_crop at build, in the crop unit the bitstream signals

### Other

- Say every event carries the verbatim app in MIGRATE
- Expose the RTMP connect app exactly as the client sent it
- Merge main and keep the playback startup send order
- Validate the RTMP stream name before checking stream state
- Require bytes 1.10 for fallible chunk reads and close the completed quest
- Share RTMP session codec errors and report rejected playback as failed
- *(rtmp)* run session capture replays through the shared decoder
- Merge remote-tracking branch 'origin/main' into quest/m1/kodecs-rtmp-trim
- *(rtmp)* decode the optional bandwidth command during server setup
- Merge pull request #82 from moq-dev/quest/m1/kodecs-rtmp-session-fuzz
- *(rtmp)* [**breaking**] share connection plumbing and trim unused API
- Merge remote-tracking branch 'origin/main' into quest/m1/kodecs-rtmp-session-fuzz
- Merge main and retain both RTMP migration notes
- Merge pull request #57 from moq-dev/quest/m1/fuzz-dev-shell
- Merge main and preserve elapsed time for RTMP capabilities
- Merge main into the fuzz dev shell branch
- Merge pull request #61 from moq-dev/quest/m2/audit-invariants
- Audit media invariants and preserve empty RTMP messages
- *(rtmp)* clarify session timestamps and release prerequisites
- Expose server capabilities on RTMP connection acceptance
- hold kodecs-pipewire unpublished until its client lands, keep Metadata, and document error-level onStatus
- *(kodecs-rtmp)* scope the unparsed-script-data claim to the server session
- Merge remote-tracking branch 'origin/main' into quest/m1/audit-code
- Merge pull request #24 from moq-dev/quest/m1/audit-tests
- clarify slice padding, CUDA storage, and prerequisites
- audit the published crate documentation
- *(kodecs-rtmp)* keep the public API unchanged; expect the lints that would grow it
- address review notes on the doc-example gate, play rejection, and fuzz seeds
- cover rejection, in-read chunk sizes, level limits, and doc examples
- *(kodecs-rtmp)* lint the fork like the rest of the workspace

### Added

- The chunk codecs, session configs, `StreamMetadata`, and `MessagePayload` implement
  `Default`. Use `amf0::Values::is_empty` to check for unread fields.

- `ClientSession::publish_data` sends a raw AMF0 data payload on the publishing stream,
  such as script data relayed from another session.

### Changed

- `ClientSession::new` returns the session directly, and handshake packet generation
  returns bytes directly. Publishing uses `PublishMode` on both sides.
- Both session error enums wrap chunk and message errors in a `Codec` variant.
  Match its inner `sessions::CodecError` to identify the failing operation.
- Removed unused events, error variants, and owned AMF0 getters. See [MIGRATE.md](MIGRATE.md).

- Client and server sessions take caller-supplied elapsed time on methods that
  generate messages. The crate drops its normal and dev dependencies on `kio`.
  See [MIGRATE.md](MIGRATE.md) for the new signatures.
- `ServerSessionEvent::DataReceived { data, timestamp }` carries every data message on
  the publishing stream as received, replacing `StreamMetadataChanged`.
- `ClientSessionEvent::UnhandleableOnStatusCode` gains `error`, whether the status level
  was `error`; an error level wins over any code, a start code included.
- A repeated `NetStream.Publish.Start` while publishing is a no-op instead of a session
  error.
- `ClientSessionEvent::ConnectionRequestAccepted` is now a struct variant with
  the server's Enhanced RTMP `caps_ex`, `video_fourccs`, and `audio_fourccs`.
  See [MIGRATE.md](MIGRATE.md) for how to update match arms.
- `RtmpTimestamp` removes `Ord` and `PartialOrd`, including ordering against
  `u32`. Use `cmp_adjacent` for wrap-aware comparisons. It returns `None` for
  values exactly half a cycle apart.
- `RtmpMessage::UserControl` now carries a `UserControlEvent` with the fields
  required by each event. See [MIGRATE.md](MIGRATE.md) for updated constructors
  and match arms.

- `ServerSessionEvent::ConnectionRequested::app_name` is the `connect` app exactly as the
  client sent it, without popping a trailing `/`, so a server can refuse the
  `rtmp://host/demo//cam` alias of `rtmp://host/demo/cam`. See [MIGRATE.md](MIGRATE.md).

### Fixed

- Malformed or premature play requests return `NetStream.Play.Failed` in `_error`.
- Invalid publish requests return a failure code in `_error`. Invalid stream names use
  `NetStream.Publish.BadName`. Invalid modes and connection state use `NetStream.Publish.Failed`.

- The chunk writer sends a header for a message with an empty payload.
- Encoding or decoding a `SetChunkSize` control message rejects zero, matching the chunk codec.

## [0.1.0]

First release: the RTMP handshake, chunk codec, AMF0, and client and server session
state machines that moq-dev/moq's `moq-rtmp` vendored as its `rml` module, a fork of
rml_rtmp and rml_amf0 hardened for untrusted input. Sessions stamp messages from kio's
ambient clock, so a simulated clock drives them in tests.

### Fixed

- Acknowledgements carry the cumulative bytes received, modulo 2^32, as RTMP defines,
  instead of the bytes since the previous acknowledgement.
- `ChunkSerializer::set_max_chunk_size` refuses 0.
