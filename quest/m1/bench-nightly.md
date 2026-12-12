# [S] Fail Nightly on verified benchmark regressions

## Goal

The Nightly benchmark job finishes all 187 paired benchmark cases within its
60-minute runner budget (sharded via `swole bench --shard`) and fails when
swole detects a regression against the previous scheduled tree. The job summary
lists the affected benchmarks and their head/base timing ratios and intervals.

## Plan

Settled (2026-12-06, maintainer on [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177#issuecomment-7462563180)):

- ✅ Keep all 187 benchmark cases and verify a full paired hosted run fits
  within the job budget rather than pruning to RTMP first.

Confirmed (2026-12-10, `/quest-plan` scope audit):

- ✅ Keep paired Nightly regression sharding for the full active 187-case
  decoder, Opus, and RTMP suite (rejected: making benchmarks on-demand only
  and closing `#177`). Nightly omits `encode-bench`, so shards must accommodate all
  187 cases.

[kixel-ai/swole#159](https://github.com/kixel-ai/swole/pull/159) (paired timing
noise) and [kixel-ai/swole#263](https://github.com/kixel-ai/swole/pull/263)
(`swole bench --shard` with suite-wide significance and report merging) are
both merged upstream. Bump the `swole` pin (CLI and Cargo crates together) to a
release or revision that carries `#263`, shard the Nightly `bench` job across a
hosted matrix and merge shard reports so the full paired suite finishes within
the 60-minute timeout, and make the Nightly job fail according to swole's
regression verdict. Nightly currently runs unsharded (timing out at 60 minutes)
and only reports estimated changes.
