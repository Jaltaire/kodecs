# Fuzzing kodecs-srt

Coverage-guided fuzzing of what a remote peer reaches: the datagram parser
(`srt_packet`), an open connection that keeps sending data (`srt_connection`), and the
listener with the connections it opens (`srt_listener`).

Run from the workspace root.

```bash
nix develop --command just fuzz srt_packet
nix develop --command just fuzz srt_connection
nix develop --command just fuzz srt_listener
```

Extra arguments pass through to libFuzzer, so `just fuzz srt_packet -- -max_total_time=300`
bounds a run, and `just fuzz --minimize srt_packet` shrinks the corpus instead. The Fuzz
workflow runs each target nightly for five minutes, resumes from the previous run's
minimized corpus, and uploads failure inputs as workflow artifacts.

## How it fits together

The target bodies are not in `fuzz_targets/`; they are in kodecs-srt's `fuzz` module
(`src/fuzz.rs`), so `just test` replays them on the pinned stable toolchain.

`just fuzz` regenerates `seeds/` from `kodecs_srt::fuzz::seeds()` before each run, then
passes `corpus/<target>/` first (libFuzzer writes what it discovers to the first
directory) and `seeds/<target>/` second, so the generated seeds stay read-only.

`srt_packet` takes a flags byte (bit 0 parses as IPv6) and one datagram. The others take
a short header and then records, each a port byte, the gap since the previous record in
units of 100µs (u16, big-endian), a length (u16, big-endian), and the datagram:

- `srt_connection`: flags (bit 0 encrypts, bit 1 adapts), the initial sequence number
  (u32, big-endian), and how many payloads the connection submits before each record. A
  port other than 0 sends from a stranger's address.
- `srt_listener`: flags (bit 0 gives the listener a passphrase, bit 1 adapts). The port
  picks one of four peer addresses.

Adapting rewrites what a real peer would have learned from this side: the destination
socket id, and a conclusion's SYN cookie. Without it a captured session is dropped as
unsolicited, since the listener mints its own cookies and socket ids. The listener's cookie
key, its socket ids, and an encrypted connection's keys come from a fixed seed, so every
input replays exactly; adapting saves the fuzzer guessing the values a peer learns.

The seeds are libsrt sessions in `src/fuzz/captures/`, under `src/` so the published
crate carries them, plus acknowledgements, losses, drop requests, and data across the
31-bit sequence number wrap.

## What the targets assert

Nothing panics. After each record, a connection's send and receive buffers stay within
their capacity, hold consecutive sequence numbers, and acknowledge and retransmit only
packets they hold, and once a timer fires, the listener remembers no ended caller whose cookies have
expired.
Every packet the listener or a connection sends parses back unchanged, and serializing
a parsed packet reaches a fixed point.

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::tests::regressions` replays as part of the normal test suite.
