# [M] Publish kodecs's dev shells to nix.moq.dev

## Goal

Every host, the merge queue, and developers substitute kodecs's Linux dev
shells (`default`, `reference-build`, `verus`) from nix.moq.dev instead of
rebuilding them. Today no cache holds the `.#verus` closure (Rust 1.100.1 with
`rustc-dev`, plus `nix/verus.nix`'s Verus) or the rust-overlay toolchain join,
so 32 of 54 queue runs from 2026-12-04 to 2026-12-07 rebuilt 13-15 derivations
(27-42 s on desktop/fedora, 120-141 s on nixos), and
[run 47763404626](https://github.com/moq-dev/kodecs/actions/runs/47763404626)
ran out of disk building Verus.

## Plan

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Promote to `m0` because uncached Verus closures caused real out-of-disk merge-queue failures and 2 to 4 minute rebuilds on 32 of 54 runs (rejected: keeping in `m1`).

Settled (2026-12-07, `/quest-import` of
[#212](https://github.com/moq-dev/kodecs/issues/212)):

- ✅ A hosted `Cache` workflow on push to `main` pushes the shells' closures to
  nix.moq.dev, modeled on moq-dev/moq's `.github/workflows/cache.yml` (`just gh
  cache` under a `cache-write` environment) (rejected: keeping the queue's
  shells in the public slot store through dotfiles' collection policy, which
  helps only that store while its disk has room, and moving `just verify` to
  the Nightly, which lets broken proofs land).

This is a hosted job nothing waits on, which the GitHub rules allow for public
repositories. Give it read-only `contents` permission, restrict it to `main`
through the environment's deployment branch policy, and cover x86_64 Linux
(the queue's platform) plus any other platform moq-dev/moq's cache job builds
where the shells evaluate. Fix the `flake.nix` `nixConfig` comment if it
still says what the cache holds. Verify with `curl <cache>/<hash>.narinfo`
returning 200 for the join, Verus, and the 1.100.1 components after a push,
and a queue run that builds no derivation.

## Waiting

- Maintainer (action): create a `cache-write` environment on moq-dev/kodecs
  limited to `main`, holding `NIX_SIGNING_KEY`, `NIX_B2_CI_ACCESS_KEY_ID`, and
  `NIX_B2_CI_SECRET_ACCESS_KEY` as moq-dev/moq's has. An agent can set the
  secrets from Bitwarden Secrets Manager via `bws` if they're stored there.
  Check: `gh api repos/moq-dev/kodecs/environments/cache-write/secrets` lists
  all three.

## Closes

- [#212](https://github.com/moq-dev/kodecs/issues/212)
