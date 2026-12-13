# [M] Model-check kodecs-srt key rotation, shutdown, and ARQ with kla

## Goal

Exhaustively verify `kodecs-srt`'s cyclic protocol sub-machines (key rotation,
shutdown/drain lifecycle, and small-window ARQ) with `kla` graph `Machine` and
`kla::live` tests running inside `just test` / `just ci` on every platform, so
replay, IV-reuse, wraparound, and termination bugs are caught before landing
without slowing CI. Non-goals: modeling `MultiplexListener` or full
`DuplexConnection` here (covered by
[kla-srt-history](/quest/m2/verification/kla-srt-history.md)), re-proving
`kodecs-h264`'s Verus surface, or adding a separate Nightly-only proof job.

## Plan

Settled (2026-12-11, `/quest-plan`):

- ✅ Use graph `Machine` + `kla::live` for `kodecs-srt` key rotation,
  shutdown/drain, and small-window ARQ, and leave `MultiplexListener`/`Connect`
  and `DuplexConnection` to bounded `kla::history` once released (rejected:
  putting all four SRT models on graph `Machine`, or leaving ARQ to bounded
  `kla::history` without cycle merging or liveness).
- ✅ Implement `Clone, PartialEq, Eq, Hash` unconditionally on the internal
  `kodecs-srt` structs used by these graph models (simpler `cfg` surface;
  use a manual `PartialEq`/`Eq`/`Hash` on the cached-cipher key holder so the
  derived expanded `aes` cipher is skipped while key bytes and rotation state
  stay hashed, and zeroize-on-drop still clears every copy) (rejected:
  `#[cfg_attr(test, derive(...))]` guards, or standalone mirror structs that
  can drift from production code).
- ✅ Run every `kla` model in `just test` / `just ci` with `kla.opt-level = 3`
  in `[profile.dev.package]` (adding `aes`/`ctr` or `kodecs-srt` there too if
  dev-profile runtime needs it) and explicit `.max_states(...)` bounds keeping
  total `kla` runtime to a few seconds (rejected: fast smoke bounds in
  `just test` plus deeper `#[ignore]` models in Nightly).

Implementation:

- **Workspace setup and internal trait impls**:
  - Add `kla = "0.4"` (published on crates.io with `Machine`, `Explore`, `Fair`,
    and `Checker::live`; MSRV 1.88) to `kodecs-srt/Cargo.toml`
    `[dev-dependencies]` and add `kla.opt-level = 3` to root `Cargo.toml`
    `[profile.dev.package]` (plus `aes`/`ctr` if dev-profile AES-CTR makes the
    key-rotation model slow).
  - Implement `Clone, PartialEq, Eq, Hash` on the crate-private structs
    exercised by the graph models (`ConnectionStatus`, `Encryption`,
    `Decryption`, `StreamEncryptionKeys`, `SendBuffer`, `ReceiveBuffer`,
    `AckHistoryWindow`, `Rtt`, and their helper types), feeding every field that
    steps or rules read into `Hash`:
    - On the encryption key/cipher holder (`StreamKey`, which caches expanded
      `aes::Aes{128,192,256}` block ciphers that lack `Eq`/`Hash`), implement `PartialEq`/`Eq`/`Hash` manually to compare and
      hash the key bytes and metadata while skipping the cached cipher (which is
      a pure function of the key bytes).
    - Replace `SendBuffer::rto_queue`'s `KeyedPriorityQueue` (which lacks
      `Eq`/`Hash`) with a hashable ordered container (such as `BTreeSet` or
      `BTreeMap`), or implement `PartialEq`/`Eq`/`Hash` over its canonical
      sorted entries.
    - Widen `SendBuffer`, `ReceiveBuffer`, and `AckHistoryWindow` from
      `pub(super)` to `pub(crate)` (or drive the ARQ model through `Sender` and
      `Receiver` under `protocol/`) so one test module can compose both sides.
- **Key rotation model (`protocol/encryption/mod.rs`, `stream.rs`)**:
  - Compose real `Encryption` and `Decryption` over a small bounded
    lossy/duplicating/reordering channel with deterministic key generation and a
    short refresh period.
  - Check safety invariants: never reuse an AES-CTR `(key, seq)` IV; delayed or
    replayed KM packets (including two-rotation-old replays) never overwrite the
    active key or break decryption of in-flight packets.
  - Check `kla::live` under weak fairness on KM delivery: key rotation completes
    and advances generations before `KeyExpired`.
- **Shutdown and drain model (`connection/status.rs`)**:
  - Drive real `ConnectionStatus` across all interleavings of local data-stream
    close, remote shutdown packet, socket close, peer idle timeout, buffer flush
    completion, and coarse deadline ticks.
  - Check safety invariants and `kla::live`: every behavior reaches
    `LinkStatus::Closed` without deadlocking; local data-stream close (while
    sender drain controls closure, with no remote shutdown or `peer_idle`)
    preserves unflushed sender media until flushed or the sender drain deadline
    expires, while remote shutdown and `peer_idle` drive receiver drain until
    flushed or the receiver drain deadline expires (`peer_idle` closing the
    sender immediately).
- **Small-window ARQ model (`protocol/sender/buffer.rs`, `protocol/receiver/buffer.rs`, `history.rs`)**:
  - Compose real `SendBuffer`, `ReceiveBuffer`, and `AckHistoryWindow` with a
    small 3 to 4 packet window initialized near the 31-bit `SeqNumber` wrap
    boundary, coarse discrete ticks, and bounded packet loss, duplication,
    reordering, NAK, ACK/ACK2, and TSBPD drop.
  - Check safety invariants: `buffer_len_bytes` matches the buffered wire sizes,
    send and receive buffers stay within their configured limits, `lost_list`
    and the RTO queue stay consistent with `buffer`, delivered messages stay in
    order, and hostile ACK/NAK/DropReq inputs never panic.
  - Check `kla::live` under fair delivery: every sent packet is eventually
    delivered or dropped by TSBPD, never wedged forever.
- **Verification**:
  - Add `.find(...)` witness tests proving each model actually reaches key
    rotation, graceful drain, and loss recovery, and confirm each invariant and
    liveness property fails on a temporarily broken variant during development.
  - Verify total `kla` test runtime stays within a few seconds under `just ci`.

## Related

- [Model-check kodecs-srt listener and connection with kla::history](/quest/m2/verification/kla-srt-history.md) - covers end-to-end `MultiplexListener`/`Connect` and `DuplexConnection` sequences once `kla::history` ships
