# [S] Stamp a kodecs-srt caller's retransmitted conclusion with the time it is resent

## Goal

A libsrt listener that only receives a caller's retransmitted conclusion
anchors the caller's playout at the true connection start, not the
retransmission's, so a lost first conclusion adds no latency to the stream.

## Plan

Found in [moq-dev/kodecs#291](https://github.com/moq-dev/kodecs/pull/291).
libsrt sets a peer's TSBPD base to the handshake's arrival minus its
timestamp (`processSrtMsg_HSREQ` in `srtcore/core.cpp`). The caller's clock
starts as it builds the conclusion, which carries timestamp 0. The
retransmission that `Connect<ConclusionWait>::retransmit` returns carries the
same 0, so when the first conclusion is lost, libsrt's base is late by the time
between the first send and the retransmission that arrived. libsrt then plays
every packet that much later. No packet is lost.

- Stamp each retransmitted conclusion with the elapsed time since the first
  send. `retransmit` takes no time, so it needs a `now: Instant`. That breaks
  the public API, so record it in `kodecs-srt/MIGRATE.md`.
- Test it the way `conclusion_carries_the_callers_clock` in
  `kodecs-srt/src/protocol/pending_connection/connect.rs` tests the first
  conclusion, with the retransmission arriving instead.

## Waiting

- Maintainer: Change `Connect<ConclusionWait>::retransmit` to take `now`, a breaking API change, so a retransmitted conclusion carries the caller's current timestamp?
  - Take `now` (Recommended) - a lost first conclusion no longer adds its retry delay to libsrt's playout for the whole stream, and the release already carries other breaking `kodecs-srt` changes
  - Leave it - keep the API, and a lossy handshake costs extra playout latency (often a few hundred milliseconds)
