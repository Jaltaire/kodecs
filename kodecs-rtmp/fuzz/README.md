# Fuzzing kodecs-rtmp

Coverage-guided fuzzing of what a remote peer reaches first: the AMF0 decoder for RTMP
commands and script data (`amf0`), and the handshake, chunk decoder, and server and
client sessions (`session`).

Run from the workspace root.

```bash
nix develop --command just fuzz amf0
nix develop --command just fuzz session
```

Extra arguments pass through to libFuzzer, so `just fuzz amf0 -- -max_total_time=300`
bounds a run, and `just fuzz --minimize amf0` shrinks the corpus instead. The Fuzz
workflow runs each target nightly for five minutes, resumes from the previous run's
minimized corpus, and uploads failure inputs as workflow artifacts.

## How it fits together

The target bodies are not in `fuzz_targets/`; they are in kodecs-rtmp's `fuzz` module
(`src/fuzz.rs`), so `just test` replays them on the pinned stable toolchain. The `amf0`
shim also registers the counting allocator its body measures with.

`just fuzz` regenerates `seeds/` from `kodecs_rtmp::fuzz::seeds()` before each run, then
passes `corpus/<target>/` first (libFuzzer writes what it discovers to the first
directory) and `seeds/<target>/` second, so the generated seeds stay read-only.

For `amf0`, the first input byte picks the message type (AMF3 data, AMF3 command, AMF0
data, or AMF0 command); the rest is its body.

For `session`, the first byte picks the session (a server, a client that plays, or a
client that publishes), the second seeds how the rest splits into reads (0 keeps it
whole, so a server stops at connect: the commands after it arrive before the target can
accept it), and the rest is the peer's bytes from the start of the handshake. The seeds
are the real connections in `src/fuzz/captures/`, under `src/` so the published crate
carries them. The handshake fills its own packets from a fixed seed
(`Handshake::with_seed`), so every input replays the same run.

## What the targets assert

`amf0`: reading a message through the session's borrowed views and walking its values
allocates nothing during AMF0 decoding. The views refer to the message's
already-buffered bytes.

`session`: nothing panics, with every request the session raises accepted so input
reaches publishing and playing. After each read the handshake holds less than a packet,
and the chunk decoder's buffered input, chunk streams, and incomplete messages stay
within the limits it enforces on a peer. Every packet the session sends back decodes on
a peer decoder fed everything the session sent.

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::tests::regressions` replays as part of the normal test suite.
