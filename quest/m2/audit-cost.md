# [L] Audit build and CI cost

## Goal

Audit build, test, and CI cost across the repository, propose concrete reductions or plan follow-up quests for regressions, and update the baseline for the next run.

## Plan

Baselines from the first run (2026-11-30, tree `d796e03`, a 32-core Linux host, Rust 1.98.1). Compare like with like:

- `just ci` warm with no edit: 3 s. After a one-line code edit in `kodecs-opus` or `kodecs-h264`, repeated: 6-8 s.
- `just ci` with an empty target dir: 10 s through mbx (every unit restored), 21 s with mbx off (clippy 5.9 s, test build 7.6 s, doctests 2.8 s, doc 2.4 s).
- `cargo test --no-run --timings` with an empty target dir and mbx off: 8.9 s. `rind` (kodecs-rtmp uses only `rind::hmac`) is 6.4 s of it and the critical path, then the kodecs-opus, kodecs-nvenc, and kodecs-rtmp test builds at 1.3-2 s each.
- Tests: about 380 across the workspace run in under 1 s (kodecs-rtmp's 219 take 0.66 s). Doctests: 2-3 s, mostly compiling.
- Merge queue build (`Merge queue / CI` on the self-hosted `public` runners): 21-35 s per group, 7-23 s of it `just ci`, across the five groups through 2026-11-30. Those groups' trees held at most kodecs-nvenc and kodecs-h264's parser. The five landings after them (moq-dev/kodecs#15, #9, #11, #13, #16) bypassed the queue, so no queue build has run on the full tree yet.
- Release (hosted `ubuntu-latest`): 90 s for the first publish of all five crates. 45 s of it is Nix substituting the dev shell, and 35 s is publishing.
- Published `.crate` sizes at 0.1.0: kodecs-opus 249 KiB, kodecs-nvenc 162 KiB (121 KiB of it, compressed, the bindgen output and the vendored NVIDIA headers it came from; 69 KiB the headers alone), kodecs-rtmp 88 KiB, kodecs-h264 55 KiB, kodecs-v4l 53 KiB.

Check first:

- Recorded history beats reruns: `gh api "repos/moq-dev/kodecs/actions/runs/<id>/jobs"` for queue step timings. Match each landing on `git log --first-parent origin/main` to a successful `merge_group` run of that commit, since a bypassed landing after a failed group would leave the counts equal.
- Nightly (V4L2) and Fuzz had not run yet. Time their first runs, and check whether fuzzing's cold ASan build or its 300 s budget dominates.
- For each of these that has landed since this run, whether it kept its cost out of the merge gate:
  - kodecs-h264's conformance harness (`kodecs-h264-harness` and `kodecs-h264-reference`, [moq-dev/kodecs#18](https://github.com/moq-dev/kodecs/pull/18)): `just test` checks every conformance stream, 99 `inputs.txt` archives (1.6 GB, about 9 minutes from the ITU cold) that `just fetch` keeps in `~/.cache/kodecs`, and keeps OpenH264 and libavcodec out of the gate in a non-default member. Check that the runner keeps that cache between runs, and the nightly `reference` and `bench` jobs' time.
  - The opus differential harness (`kodecs-opus-harness`, [moq-dev/kodecs#19](https://github.com/moq-dev/kodecs/pull/19)): C libopus built from a tarball, and the RFC 8251 test vectors.
  - The Verus spike ([moq-dev/kodecs#17](https://github.com/moq-dev/kodecs/pull/17), verdict in `quest/m1/kodecs-h264/decoder/README.md`): `just verify` is in the gate through the `.#verus` shell; time it, and check whether that shell's toolchain and Verus come from a binary cache.
  - Nightly benches (`quest/m1/bench-nightly.md`): their hosted runtime.

Rejected:

- Installing cargo-fuzz from nixpkgs rather than `cargo install` in fuzz.yml. moq-dev/moq's identical step takes 20-25 s per job, and `just fuzz` would still need rustup's nightly.
- An mbx or Actions cache in release.yml. It would save at most the 45 s substitution on a job nothing waits on, and restoring a cache into the job holding the publish credentials invites cache poisoning.
- A slimmer release shell without the C toolchain: rustc links through `cc`.
- Excluding kodecs-nvenc's vendored headers from its package: they hold the package's only copy of NVIDIA's license notice, which covers the bindings generated from them.

No `Required` on m1: m1 also holds kodecs-h264's decoder, which would hold this audit for months.

## Role

- advice

## Scheduled

- 2026-12-07 - one week after the last run
