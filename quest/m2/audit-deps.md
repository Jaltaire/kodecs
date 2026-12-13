# [M] Audit dependencies

## Goal

Audit Cargo dependencies, Rust pins, and vendored upstream drift, plan follow-up upgrades, and update the baseline for the next run.

## Plan

Baseline from the [2026-12-13 audit](https://github.com/moq-dev/kodecs/pull/290)
of [main](https://github.com/moq-dev/kodecs/commit/af9dcdd06533e2cba3082649d46ea9652825a5f2).

- Compare the direct registry versions in `cargo metadata --locked` with
  crates.io, including releases outside the manifest ranges. Of 43 direct
  registry dependencies only [swole](/quest/m1/swole-0-2.md) trailed its
  latest stable release (0.1.1 to 0.2.0). `cargo update --dry-run` found no
  compatible updates. Check renamed crates too. The [model-checking plan](https://github.com/moq-dev/kodecs/pull/266)
  targets `klaw` 0.4.1 to replace `kla` 0.4.0. The latest `klaw` was 0.5.0.
- Resolve each `*/fuzz/Cargo.toml` separately. All six used `libfuzzer-sys`
  0.4.13 with the 2026-11-22 nightly pinned in `flake.nix`. Check
  `kodecs-h264/verify/Cargo.lock` against the [Verus release](https://github.com/moq-dev/kodecs/pull/295)
  and its exact `vstd` version. The December 13 `vstd` preceded the matching
  Linux binaries.
- Compare the [Rust build pin](/quest/m2/rust-toolchain.md) with moq-dev/moq
  for shared mbx artifacts (both 1.98.1). Separately, fresh default-feature
  consumers of the nine published crates and the eleven publishable libraries
  in this tree passed `cargo check` on Rust 1.91.0 on x86_64 Linux.
- Check workflow SHAs against upstream release tags and Windows tool versions
  against the Nix shell. Weekly Dependabot covers action pins. This run found
  newer tags for `mr-boxington-action` (1.10.0), `install-action` (2.91.1)
  and Quest (0.39.12, unchanged `setup-mbx` action).

Leave libopus, the NVIDIA Video Codec SDK and all forked upstreams to
[upstream-sync](/quest/m2/upstream-sync.md).

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate).

## Role

- advice

## Scheduled

- 2026-12-20 - one week after the previous run
