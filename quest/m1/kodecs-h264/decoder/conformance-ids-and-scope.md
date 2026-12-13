# [S] Verify H.264 conformance picture IDs and freeze in-scope stream count

## Goal

`kodecs-h264-harness`'s conformance suite verifies every output picture's exact
`picture.id` (matching independent output order and forming a bijection over
`0..N`) and asserts that all 99 streams listed in `conformance.txt` remain
`in_scope`, so neither corrupted/zeroed frame tags nor an accidental narrowing
of `Sps::check_decoder_scope()` can pass conformance silently. Non-goals:
changing `kodecs-h264`'s decoder behavior or adding a cross-codec verification
framework.

## Plan

Two blind spots in `kodecs-h264-harness`:

- `kodecs-h264-harness/src/conformance.rs` (`compare()`) uses `picture.id` only
  to look up `units.0.get(id).size`. On any constant-resolution stream, a
  decoder returning `picture.id = 0` for every picture (or swapping B-frame IDs)
  passes conformance without error.
- `kodecs-h264-harness/tests/conformance.rs` (`kodecs()`) branches on
  `in_scope(&bitstream)`, which calls `kodecs_h264::Sps::check_decoder_scope()`.
  If a regression accidentally narrows `check_decoder_scope()` so an in-scope
  stream returns `Error::Unsupported`, `in_scope()` flips to `false` too and
  the test still passes.

Settled (2026-12-12, `/quest-plan`):

- ✅ Verify exact output-order `picture.id` plus `0..N` bijection across all 99
  conformance streams, and freeze the expected 99-stream `in_scope` set
  (rejected: checking only `0..N` uniqueness without exact output order).

Implementation:

- In `kodecs-h264-harness/src/conformance.rs`:
  - Track seen `picture.id` values in `compare()` and fail immediately on an
    out-of-range or duplicate ID (enforcing a `0..units.0.len()` bijection even
    for streams without a recorded order).
  - Verify exact per-picture output-order `picture.id` against an independent
    expected ordering for every stream in `conformance.txt` (generated/verified
    via FFmpeg in `kodecs-h264-reference` and stored cleanly in
    `kodecs-h264-harness`, e.g. a checked-in expected-order manifest or compact
    hash/list per stream, with a `kodecs-h264-reference` test asserting FFmpeg
    matches it).
- In `kodecs-h264-harness/tests/conformance.rs`:
  - Assert that every stream in `conformance.txt` (all 99) satisfies
    `in_scope(&bitstream)` (or assert the exact expected in-scope count matches
    `conformance.txt`'s 99 streams) so narrowing `check_decoder_scope()` fails
    loudly instead of silently flipping a stream to expected-`Unsupported`.
  - Extend `Tampered` and `tampered()` to cover zeroing every `picture.id` on a
    constant-resolution stream and swapping two output `picture.id`s on a
    reordered B-frame stream, confirming both fail `archive.check(...)`.
- Verify `nix develop --command just ci` and `nix develop --command just
  reference` pass.
