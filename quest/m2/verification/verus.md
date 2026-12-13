# [S] Upgrade the H.264 proof toolchain for derived trait checks

## Goal

Run the existing H.264 proofs under Verus's new checks for derived
[`Debug`](https://github.com/verus-lang/verus/pull/3436) and
[`PartialEq`](https://github.com/verus-lang/verus/pull/3428) implementations.
Keep the parser, reference-picture and kernel-call contracts intact.

## Plan

The [dependency audit](https://github.com/moq-dev/kodecs/pull/290) tried
[Verus 0.2026.12.06.d8ac11a](https://github.com/verus-lang/verus/releases/tag/release/0.2026.12.06.d8ac11a)
in place of 0.2026.11.22.1ce6a59. The new verifier follows generated
`Debug` code into two types already marked `external_body`. It rejects
`Kernels::h16`'s function pointer in `decode/mc.rs` and field access on the
opaque `Motion` in `decode/picture.rs`.

- Update the root `rust-overlay` input for Rust 1.100.1, which the new
  verifier links against. Keep the workspace build pin independent.
- Update the release, both Linux asset hashes and the matching Rust toolchain
  in `nix/verus.nix` together with `kodecs-h264/verify/Cargo.toml` and its
  lockfile. The December 6 release uses `vstd = "=0.0.0-2026-12-06-0432"`.
- Keep both types opaque and preserve their runtime `Debug` output. Adding
  `#[cfg_attr(verus_keep_ghost, verifier::external_derive(Debug))]` to just
  those two types in a scratch copy passed on x86_64 Linux (407 verified,
  zero errors). Declare `cfg(fuzzing)` in the proof manifest's `check-cfg`
  list for the shared decoder's fuzz gates, which warned during the trial.
  Run `nix develop --command just verify` on the shared H.264 source.

## Hosts

- linux - the flake packages Verus for Linux
