# [S] Adopt quest.toml content-addressed task caching

## Goal

`kodecs` declares its `just ci` gate tasks (`check`, `test`, `verify`, and lints) in `quest.toml` with explicit input globs so merge-queue candidates and local pre-push runs skip unchanged heavy tasks (such as `just verify` Verus proofs and the 40s to 136s test harnesses when only docs, quests, or unrelated crates change).

Non-goals: replacing `cargo test` with `swole test` (owned by [test-swole](/quest/m1/test-swole.md)) or changing the Windows Nightly runner.

## Plan

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Move from `m0` to `m1` alongside [test-swole](/quest/m1/test-swole.md) and ci-setup-mbx so `m0` stays reserved for broken landing, CI, and publishing (rejected: keeping in `m0`; promoting all CI-velocity quests into `m0`).

Evidence from the cost audit in open PR [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209) (151 merge-queue runs): the merge gate grew to a median of 72 s on `desktop`, 88 s on `fedora`, and 277 to 283 s on `nixos` slots (run `48612696787` took 6m39s in `Check and test the merge group`), dominated by `just verify` (Verus proofs) and the conformance/Opus harnesses even on PRs that do not touch those crates.

Coordinate with [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209), [test-swole](/quest/m1/test-swole.md), and the `quest` CLI bump in [moq-dev/kodecs#194](https://github.com/moq-dev/kodecs/pull/194).

Implementation guidance:

- The pinned `quest` CLI in `flake.lock` (`005acfe`) already supports `quest test` manifest execution (`quest test --help`; coordinate with `#194` if a newer `quest.toml` feature is needed).
- Add `quest.toml` partitioning `just ci` (`ci: check test verify` in `justfile`) into coarse, high-value tasks with explicit input globs (focusing on the slow work: `quest-check`, `lint`, `clippy`, `test`, and `verify` for `kodecs-h264` Verus proofs), ensuring every task's inputs include lockfiles (`Cargo.lock`, `flake.lock`, `rust-toolchain.toml`, `inputs.txt`) and scripts that affect its result.
- Update `just ci` on Unix to invoke `quest test --tier gate --all` (so shallow merge-queue checkouts do not need a merge base) while keeping standalone `just check`, `just test`, `just verify`, and Windows Git Bash compatibility intact.
- Measure before and after wall time on a clean second `just ci`, a quest-only edit (confirming Rust compiles and Verus `verify` skip), and a `kodecs-h264` edit (confirming `verify` still runs).

## Related

- [Run tests concurrently with swole test](/quest/m1/test-swole.md) - speeds up uncached Rust test execution
- [Audit build and CI cost](/quest/m2/audit-cost.md) - tracks merge-queue timing
