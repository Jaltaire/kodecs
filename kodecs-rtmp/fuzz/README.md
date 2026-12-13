# Fuzzing kodecs-rtmp

Coverage-guided fuzzing of what a remote peer reaches first: the AMF0 decoder for RTMP
commands and script data (`amf0`), the chunk decoder (`rtmp_chunk`), the handshake
(`rtmp_handshake`), and all of them together behind the server and client sessions
(`session`).

Run from the workspace root.

```bash
nix develop --command just fuzz amf0
nix develop --command just fuzz rtmp_chunk
nix develop --command just fuzz rtmp_handshake
nix develop --command just fuzz session
```

Extra arguments pass through to libFuzzer, so `just fuzz amf0 -- -max_total_time=300`
bounds a run, and `just fuzz --minimize amf0` shrinks the corpus instead. The Fuzz
workflow runs each target nightly for five minutes, resumes from the previous run's
minimized corpus, and uploads failure inputs as workflow artifacts.

## How it fits together

The target bodies are not in `fuzz_targets/`; they are in kodecs-rtmp's `fuzz` module
(`src/fuzz.rs` and `src/fuzz/`), so `just test` replays them on the pinned stable toolchain. The `amf0`
shim also registers the counting allocator its body measures with.

`just fuzz` regenerates `seeds/` from `kodecs_rtmp::fuzz::seeds()` before each run, then
passes `corpus/<target>/` first (libFuzzer writes what it discovers to the first
directory) and `seeds/<target>/` second, so the generated seeds stay read-only.

For `amf0`, the first input byte picks the message type (AMF3 data, AMF3 command, AMF0
data, or AMF0 command); the rest is its body.

For `rtmp_chunk`, the first byte's low bit picks the mode and the second seeds how the
wire splits into reads (0 keeps it whole). A round trip (bit clear) reads the rest as
operations: data messages on chunk stream IDs spanning every basic header form, with
the header compression, timestamp delta (extended ones included), and length the input
chooses; Set Chunk Size; and Abort; each followed by sending a few chunks from streams
the first byte's other bits pick. Its own encoder writes them, independent of
`ChunkSerializer`. In hostile mode (bit set) the rest is a peer's bytes. The seeds are
round trips covering every header form, a chunk size change and abort mid-message, and
the post-handshake bytes of each capture.

For `rtmp_handshake`, the first byte's low bit picks the side under test (a server or a
client), its next bit picks the peer (the rest of the input as a hostile peer's bytes,
or a real peer of the other type, seeded by the remaining bits, that sends the rest of
the input after its handshake), and the second byte seeds how each side's bytes split
into reads. The seeds are seeded peers, the original handshake's echoing peer, and each
capture's handshake.

For `session`, the first byte picks the session modulo 3 (a server, a client that plays,
or a client that publishes), and the quotient's bit pairs answer each request the
session raises in turn: 1 rejects, 2 stops, and 0 or 3 accepts. The second byte seeds
how the rest splits into reads (0 keeps it whole, so a server stops at connect: the
commands after it arrive before the target can accept it), and the rest is the peer's
bytes from the start of the handshake. The seeds are the real connections in
`src/fuzz/captures/`, under `src/` so the published crate carries them, and scripted
peers that advertise Enhanced RTMP, send Set Peer Bandwidth, and close their stream
with `closeStream`, answered so they reach rejection and stopping too. Each handshake
fills its own packets from a fixed seed (`Handshake::with_seed`), so every input
replays the same run.

## What the targets assert

`amf0`: reading a message through the session's borrowed views and walking its values
allocates nothing during AMF0 decoding. The views refer to the message's
already-buffered bytes.

`rtmp_chunk`: a round trip decodes to exactly the messages whose last chunk was sent,
in that order, across interleaved chunk streams, chunk size changes between a message's
chunks, aborts, and any read split. On hostile bytes, after each read the decoder's
buffered input, chunk streams, and incomplete messages stay within the limits it
enforces on a peer, it never hands out more payload bytes than it was given, and after
a decode error it refuses all further input.

`rtmp_handshake`: either side refuses only a foreign version byte, completes exactly
when the peer's version byte and two packets have arrived, hands back every byte after
them, sends each of its own packets once, and holds less than a packet while waiting.
With a real peer, both sides complete.

`session`: nothing panics, with each request the session raises accepted, rejected, or
stopped as the input chooses. After each read the handshake holds less than a packet,
and the chunk decoder's buffered input, chunk streams, and incomplete messages stay
within the limits it enforces on a peer. Every packet the session sends back decodes on
a peer decoder fed everything the session sent.
A client that stopped its stream never fails on `onStatus` or media for that stream still in
flight: the target decodes the server's bytes alongside the session and fails when such a
read, carrying nothing on any other stream, ends it.

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
