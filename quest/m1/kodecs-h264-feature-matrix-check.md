# [S] Check kodecs-h264 decoder-only feature combination in just clippy

## Goal

`just clippy` lints `kodecs-h264` with `--no-default-features --features decode`
alongside its existing `--no-default-features` check, so Cargo workspace
feature unification cannot hide decoder code or tests that depend on
`encode`; the decoder tests' `Rng` moves out of `encode::test` so they pass
it. Non-goals: changing `kodecs-h264`'s Cargo features or public API.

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

Decided 2026-12-13 (maintainer, /quest-run): ✅ move the kernel benchmark into `kodecs-h264-harness` and drop `kodecs-h264`'s self dev-dependency, folding in the shared test `Rng` move (rejected: lint only the decoder library; drop both quests), because the settled `--all-targets` decode-only lint can then see decoder tests that reach into `encode`.

Implementation:

- Move `kodecs-h264/benches/kernels.rs`, its `[[bench]]` target, and its
  `swole` dev-dependency into `kodecs-h264-harness`, which already enables
  `internals`, and delete `kodecs-h264`'s self dev-dependency.
- Move `Rng` from `kodecs-h264/src/encode/test.rs` into a small shared
  `#[cfg(test)]` module under `kodecs-h264/src/` as `pub(crate) struct Rng`,
  and point the decoder tests (`decode/slice/inter.rs`, `decode/mc/tests.rs`,
  `decode/deblock/test.rs`) and encoder tests (`encode/transform.rs`,
  `encode/cavlc/test.rs`, `encode/test.rs`) at it. Culprit for the coupling:
  [moq-dev/kodecs#202](https://github.com/moq-dev/kodecs/pull/202).
- Decide whether `internals.rs`'s non-test xorshift `Rng`, which the moved
  kernel benchmark uses, shares this definition or stays separate.
- Add `cargo clippy -p kodecs-h264 --all-targets --no-default-features
  --features decode --locked -- -D warnings` to `justfile`'s `clippy` recipe
  next to the `--no-default-features` one.
- Verify on broken variants (decoder library code, then a decoder test,
  referencing `crate::encode`) that `just clippy` fails, then confirm
  `nix develop --command just ci` passes.
