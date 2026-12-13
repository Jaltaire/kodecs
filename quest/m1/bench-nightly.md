# [S] Fail Nightly on verified benchmark regressions

## Goal

The Nightly benchmark job finishes the full paired benchmark suite within its
60-minute hosted runner budget on `swole 0.2`, and fails when `swole`'s schema
v3 report records a `slower` verdict against the previous scheduled tree,
listing affected benchmarks and their head/base timing ratios and 95% intervals
in the job summary. Non-goals: gating `encode-bench`, moving `bench` onto
self-hosted runners, switching Nightly to `swole sim`, or relaxing `swole`'s exact crate
pins ([moq-dev/kodecs#258](https://github.com/moq-dev/kodecs/issues/258)).

## Plan

Settled (2026-12-06, maintainer on [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177#issuecomment-7462563180)):

- ✅ Keep all 187 benchmark cases and verify a full paired hosted run fits
  within the job budget rather than pruning to RTMP first.

Settled (2026-12-12, `/quest-plan`, superseding the stale `--shard` / `0.1.1`
plan in [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177)):

- ✅ Upgrade to `swole 0.2.0` and keep paired wall-clock `swole bench` on
  Nightly (schema v3, failing on `verdict == "slower"`), re-measuring
  single-runner runtime without the deleted A/A calibration pass before adding
  dynamic `--benchmarks` matrix sharding if the suite still exceeds 60 minutes
  (rejected: switching Nightly to deterministic `swole sim` instruction counts;
  dropping Nightly benchmarks). The suite is every active workspace benchmark
  except `encode-bench`, including ones added since the 187 were counted.

Context from upstream `kixel-ai/swole` `0.2.0`:

- `swole 0.2.0` removed `--shard` and deleted the 8×/1× A/A noise calibration
  pass and per-suite Bonferroni split ([kixel-ai/swole#324](https://github.com/kixel-ai/swole/pull/324))
  — the ~30× overhead that caused seven consecutive scheduled Nightly `bench`
  runs to time out at 60 minutes (latest:
  [run 49037243014](https://github.com/moq-dev/kodecs/actions/runs/49037243014)).
- `bench --report` is now `schema_version == 3`, dropping `change.cutoff` and
  per-benchmark `noise`; every paired change carries `change.verdict` (`slower`
  when `lower > 1.02`, `faster` when `upper < 0.98`, else `unchanged`).

Implementation, on top of the flake's CLI and every bench crate's exact `swole`
pin at 0.2, whose Nightly report step already requires schema v3, `mode ==
"bench"`, and nonempty `benchmarks`, rejects a malformed paired record, and
summarizes every non-`unchanged` verdict with `value`, `lower`, and `upper`:

- Fail `.github/workflows/nightly.yml`'s report step when any paired benchmark
  has `verdict == "slower"`.
- Discover the full active benchmark list dynamically via `swole list` (do not
  hardcode case counts, which grow as new benches land). Time a full paired
  hosted run on `swole 0.2`:
  - If one hosted runner finishes comfortably inside the 60-minute budget, keep
    a single job.
  - If it still approaches or exceeds 60 minutes, distribute the dynamic
    `swole list` output across a hosted matrix via `--benchmarks` (safe now
    that per-suite Bonferroni is gone), merge/check all shard reports in a
    fan-in job, and verify 100% coverage of discovered benchmarks.
- Validate the replacement workflow and report step with:
  - A/A (identical build) passing with zero `slower` verdicts;
  - an intentional slowdown failing the job and listing the regressed case in
    the summary;
  - complete coverage accounting against `swole list`, plus `actionlint` and
    `nix develop --command just ci`.
