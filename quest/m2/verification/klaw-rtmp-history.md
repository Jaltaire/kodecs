# [S] Model-check kodecs-rtmp sessions with klaw::history

## Goal

Exhaustively check bounded protocol sequences on real `ClientSessionAny` and
`ServerSessionAny` instances in `kodecs-rtmp` using `klaw::history` inside
`just test` / `just ci`, catching wire-level client/server desynchronization and
adversarial peer command-ordering bugs without refactoring `HashMap` or `f64`
transaction IDs to satisfy `Eq + Hash`. Non-goals: modeling AMF0 or chunk codec
parsing (covered by `kodecs-rtmp`'s `proptest` suites and its `amf0`,
`rtmp_chunk`, and `rtmp_handshake` fuzz targets).

## Plan

Settled (2026-12-11, `/quest-plan`; updated 2026-12-12, `/quest-plan` — `kixel-ai/kla`
renamed to `kixel-ai/klaw`, whose `0.4.1` release shipped `klaw::history`,
clearing the upstream wait):

- ✅ Use bounded `klaw::history` for `kodecs-rtmp` sessions instead
  of graph `Machine` (rejected: skipping RTMP or forcing `HashMap`/`f64`
  session internals into `Clone + Eq + Hash`).
- ✅ Run all models in `just test` / `just ci` with `klaw.opt-level = 3` in
  `[profile.dev.package]` and depth bounds tuned to a few seconds total
  (rejected: Nightly-only `#[ignore]` models).

Implementation:

- Add the latest `klaw` (`0.5.0` at planning) to `kodecs-rtmp/Cargo.toml`
  `[dev-dependencies]`, and ensure `klaw.opt-level = 3` is set in root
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
