# [M] Audit dependencies

## Goal

Audit Cargo dependencies, Rust pins, and vendored upstream drift, plan follow-up upgrades, and update the baseline for the next run.

## Plan

Baseline: 2026-11-30. Compare Cargo releases against the resolved versions in
`Cargo.lock` and check the standalone `*/fuzz/Cargo.toml` and
`kodecs-h264/verify/Cargo.toml` manifests separately.
Use GitHub tag SHAs to compare workflow pins. Leave libopus, the NVIDIA Video
Codec SDK, and every forked upstream to
[upstream-sync](/quest/m2/upstream-sync.md). Compare the Rust build pin with moq-dev/moq's for shared
mbx artifacts, and treat the published crates' Rust floor as a separate check.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate).

## Role

- advice

## Scheduled

- 2026-12-07
