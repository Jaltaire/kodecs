# [S] Bump swole to 0.2 for fused test lints and parallel bench checks

## Goal

The flake's swole CLI and the bench crates' `swole` requirement move to 0.2
together. `just test` lints through `swole test`'s fused clippy build, which
0.2 extends to benches and examples, so `just clippy` drops its
`cargo clippy --all-targets --all-features` pass where `swole test` runs (Windows
keeps it), and the `harness = false` benches get their one-pass check in
`swole test`'s parallel batches instead of a serial `cargo test --benches`. The
Nightly's report step reads 0.2's bench report.

## Plan

Evidence ([moq-dev/kodecs#281](https://github.com/moq-dev/kodecs/pull/281)),
which switched `just test` to `swole test` on the pinned 0.1.1:

- 0.2.0 (tag `cargo-swole-v0.2.0`, commit `59ad9a24`) lints benches and
  examples in the test build, runs benches under Cargo `--benches`, stops
  dispatch on a failure, and keys cached passes on loaded ELF segments rather
  than debuginfo, so they replay across checkouts.
- Its `swole bench --report` writes `schema_version` 3; the Nightly's
  "Report benchmark changes" step rejects all but 1.
- It deletes `swole bench --shard`
  ([kixel-ai/swole#315](https://github.com/kixel-ai/swole/pull/315));
  [bench-nightly](/quest/m1/bench-nightly.md) now plans on 0.2's
  `--benchmarks` instead.
- 0.2.0 still requires the bench crates' `swole` to be its exact release;
  wire-protocol versioning
  ([kixel-ai/swole#342](https://github.com/kixel-ai/swole/pull/342)) landed
  after it, so the `=` requirement and `flake.nix`'s lockstep comment can relax
  only from the release that carries it.
- `swole test` is a bridge until `kixel-ai/rust2`'s `vango test` absorbs it
  ([kixel-ai/swole#294](https://github.com/kixel-ai/swole/issues/294)).

## Waiting

- Maintainer: Bump swole to 0.2 now, or stay on 0.1.1 until `vango test` replaces `swole test`?
  - Bump now (Recommended) - one clippy build instead of two, bench checks in parallel, and cached test passes shared across worktrees and runners; costs a Nightly report update, and unblocks bench-nightly, whose plan builds on 0.2
  - Stay on 0.1.1 - no churn on a runner swole plans to retire, keeps the separate clippy pass and serial bench checks

## Related

- [bench-nightly](/quest/m1/bench-nightly.md) - requires this bump to fail Nightly on 0.2's regression verdicts
