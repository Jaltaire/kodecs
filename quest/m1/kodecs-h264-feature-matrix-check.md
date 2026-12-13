# [XS] Check kodecs-h264 decoder-only feature combination in just check

## Goal

`just clippy` lints `kodecs-h264` with `--no-default-features --features decode`
alongside its existing `--no-default-features` check, so Cargo workspace
feature unification cannot hide decoder code that accidentally depends on
`encode`. Non-goals: changing `kodecs-h264`'s Cargo features or public API.

## Plan

[moq-dev/kodecs#255](https://github.com/moq-dev/kodecs/pull/255) split
`kodecs-h264` into `decode` and `encode` features, and `justfile`'s `clippy`
recipe lints `-p kodecs-h264 -p kodecs-h265 --no-default-features`, which
covers syntax-only builds but no `decode`-without-`encode` build.

Settled (2026-12-12, `/quest-plan`):

- ✅ Add a `decode`-only `cargo clippy --all-targets` check to `just check`
  (rejected: testing only `--no-default-features` and `--all-features`).

That settled check can no longer see test targets without `encode`:
`kodecs-h264`'s self dev-dependency (`features = ["internals"]`, added with the
kernel benchmarks) enables `internals`, which enables `encode`, in every
`--all-targets` build. On `main`, `cargo clippy -p kodecs-h264
--no-default-features --features decode` passes for the library alone, and the
`--all-targets` variant would pass even with decoder tests importing
`crate::encode::test::Rng`.

Implementation (once the wait below is settled):

- Add the chosen `cargo clippy -p kodecs-h264 --no-default-features --features
  decode --locked -- -D warnings` line to `justfile`'s `clippy` recipe next to
  the `--no-default-features` one.
- Verify on a broken variant (temporarily referencing `crate::encode` from
  decoder library code) that `just clippy` fails, then confirm `nix develop
  --command just ci` passes.

## Waiting

- Maintainer: The settled `--all-targets` decode-only lint can't exclude `encode` from test builds, because `kodecs-h264`'s self dev-dependency turns on `internals` and so `encode`. What should the check cover?
  - Drop the self dev-dependency (Recommended) - move `kodecs-h264/benches/kernels.rs` and its `swole` dev-dependency into `kodecs-h264-harness`, which already enables `internals`, so the settled `--all-targets` decode-only lint sees decoder tests without `encode` and the shared-`Rng` move becomes checkable
  - Lint the decode-only library only - drop `--all-targets` for one cheap clippy pass catching decoder library code that reaches into `encode`; test-only coupling stays invisible
  - Drop this quest - rely on `--no-default-features` and `--all-features` alone

## Related

- [Move kodecs-h264 test Rng out of encode::test](/quest/m0/kodecs-h264-shared-test-rng.md) - removes the existing `decode`-to-`encode` test import
