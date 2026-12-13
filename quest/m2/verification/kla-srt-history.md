# [S] Model-check kodecs-srt listener and connection with kla::history

## Goal

Exhaustively check bounded event sequences on real production
`MultiplexListener`, `Connect`, and `DuplexConnection` instances in `kodecs-srt`
using `kla::history` inside `just test` / `just ci`, catching handshake,
SYN-cookie, retirement, and end-to-end connection edge cases without forcing
`HashMap`, `RandomState`, `ArrivalSpeed`, or `SocketStatistics` into
`Clone + Eq + Hash`. Non-goals: proving multi-cycle liveness here (covered by
[kla-srt-graph](/quest/m2/verification/kla-srt-graph.md)).

## Plan

Settled (2026-12-11, `/quest-plan`):

- ✅ Use bounded `kla::history` for end-to-end `MultiplexListener`/`Connect` and
  `DuplexConnection` sequences rather than refactoring telemetry and hash-map
  fields into `Clone + Eq + Hash` (rejected: putting all four SRT models on
  graph `Machine`).
- ✅ Run all models in `just test` / `just ci` with `kla.opt-level = 3` and
  depths tuned to finish in a few seconds total (rejected: Nightly-only
  `#[ignore]` models).

Implementation:

- Bump `kla` in `kodecs-srt/Cargo.toml` `[dev-dependencies]` to the first
  release shipping `kla::history`.
- **Listener and caller handshake history model (`listener/mod.rs`, `listener/session.rs`, `pending_connection/connect.rs`)**:
  - Replay fresh `MultiplexListener` (seeded through its injected RNG, which also
    keys its cookies) and 1 to 2 `Connect` callers across bounded sequences (depth 4 to 6) of
    induction/conclusion delivery, loss, duplication, reordering, SYN-cookie
    bucket ticks, caller restart/replacement from the same address, and async
    `AccessControlResponse` (`Accepted`, `Rejected`, `Dropped`).
  - Assert `sessions` and `retired` remain bounded (`assert_bounded`), a late or
    replayed conclusion never reopens a retired session or displaces a newer
    caller, and rejected or dropped callers never reach `Open`.
  - Add `.find(...)` witnesses reaching `Open`, `Rejected`, and same-address
    replacement.
- **End-to-end `DuplexConnection` history model (`connection/mod.rs`)**:
  - Replay a real paired caller/listener `DuplexConnection` across bounded
    sequences of data sends, packet delivery/drop/reorder, coarse timer ticks,
    shutdown, and key refresh responses.
  - Assert send/receive buffer bounds, no panics, and clean teardown invariants,
    confirming each check fails on a temporarily broken variant during
    development.

## Waiting

- kixel-ai/kla: release `kla` with the bounded `History` API (`https://github.com/kixel-ai/kla/blob/main/quest/m1/history/serial.md`); verify with `cargo info kla` and `https://docs.rs/kla`

## Required

- [Model-check kodecs-srt key rotation, shutdown, and ARQ with kla](/quest/m2/verification/kla-srt-graph.md) - wires `kla` dev-dependency and `kla.opt-level = 3` for `kodecs-srt`
