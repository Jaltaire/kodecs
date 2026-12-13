# [S] Model-check kodecs-rtmp sessions with kla::history

## Goal

Exhaustively check bounded protocol sequences on real `ClientSessionAny` and
`ServerSessionAny` instances in `kodecs-rtmp` using `kla::history` inside
`just test` / `just ci`, catching wire-level client/server desynchronization and
adversarial peer command-ordering bugs without refactoring `HashMap` or `f64`
transaction IDs to satisfy `Eq + Hash`. Non-goals: modeling AMF0 or chunk codec
parsing (covered by `kodecs-rtmp`'s `proptest` suites and by
[fuzz-expansion](/quest/m2/verification/fuzz-expansion.md)).

## Plan

Settled (2026-12-11, `/quest-plan`):

- ✅ Use bounded `kla::history` for `kodecs-rtmp` sessions once released instead
  of graph `Machine` (rejected: skipping RTMP or forcing `HashMap`/`f64`
  session internals into `Clone + Eq + Hash`).
- ✅ Run all models in `just test` / `just ci` with `kla.opt-level = 3` in
  `[profile.dev.package]` and depth bounds tuned to a few seconds total
  (rejected: Nightly-only `#[ignore]` models).

Implementation:

- Add `kla` (at the release shipping `kla::history`) to `kodecs-rtmp/Cargo.toml`
  `[dev-dependencies]`, and ensure `kla.opt-level = 3` is set in root
  `Cargo.toml` `[profile.dev.package]`.
- **Client and server session composition model (`sessions/client/mod.rs`, `sessions/server/mod.rs`, `sessions/connection.rs`)**:
  - Replay fresh `ClientSessionAny` and `ServerSessionAny` through bounded
    sequences (depth 4 to 6) of `connect`, `accept_connect`/`reject_connect`,
    `createStream`, `publish`/`play`, `accept_*`/`reject_*`, `_error` responses,
    `closeStream`/`deleteStream`, `SetChunkSize`, `WindowAcknowledgement`, and
    media packets, including pipelined and out-of-order peer messages.
  - Assert client/server lifecycle agreement (e.g. a server accepting
    publish/play reaches the matching active state with the client, `_error`
    from `PublishRequested`/`PlayRequested` returns `ClientSession` to
    `Connected`, no duplicate `NetStream.Play.Start`, no infinite ack loop on
    zero window, and no panics or wedged non-terminal states).
  - Add `.find(...)` witnesses reaching `Publishing`, `Playing`, rejected
    connect/publish, and `_error` recovery, and confirm invariants fail on a
    temporarily broken variant during development.

## Waiting

- kixel-ai/kla: release `kla` with the bounded `History` API (`https://github.com/kixel-ai/kla/blob/main/quest/m1/history/serial.md`); verify with `cargo info kla` and `https://docs.rs/kla`
