# [S] Adopt kixel-ai/quest's shared setup-mbx action on Nightly

## Goal

Adopt `kixel-ai/quest`'s pinned `setup-mbx` action with `auth: oidc` across all
four hosted stable-Cargo Nightly jobs (`bench`, `v4l2`, hosted runs of
`reference`, and `windows`) so Cargo builds share the Kixel Quest remote cache
and enforce `mbx doctor` and the standard `MBX_*` defaults, without touching
self-hosted `queue-build.yml`, `release.yml`, or `fuzz.yml` (or self-hosted
`main` runs of `reference` once
[ci-public-async](/quest/m1/ci-public-async.md) lands).

## Plan

Imported 2026-12-07 from [#217](https://github.com/moq-dev/kodecs/issues/217).
[kixel-ai/quest#1578](https://github.com/kixel-ai/quest/pull/1578) merged on
2026-12-08 (`54e5e7a1a27cd1ede68b91d1ae99becb8fa6f0f3`), so this is unblocked.

Settled (2026-12-07, `/quest-import` of
[#217](https://github.com/moq-dev/kodecs/issues/217)):

- ✅ Adopt `kixel-ai/quest/.github/actions/setup-mbx@<sha>` with `auth: oidc`
  across all four hosted stable-Cargo jobs in `.github/workflows/nightly.yml`
  (`bench`, `v4l2`, `reference`, and `windows`) (rejected: `bench` only, which
  leaves `v4l2`, `reference`, and `windows` compiling cold every night;
  `auth: static`, which would require provisioning per-repo bucket secrets).

Implementation guidance:

- Pin `kixel-ai/quest/.github/actions/setup-mbx@<sha>` to
  `54e5e7a1a27cd1ede68b91d1ae99becb8fa6f0f3` or a verified descendant containing
  `#1578` (do not use `flake.lock`'s older `005acfec` revision; if aligning
  `flake.lock`, bump its `quest` input in the same PR).
- Grant `id-token: write` in `permissions:` for `bench`, `v4l2`, `reference`,
  and `windows` (preserving `contents: read`, plus `actions: write` on `bench`
  and `windows` for inputs cache cleanup).
- In `bench`: replace the inline `jdx/mr-boxington-action` (`backend: local`),
  the `actions/cache` step on `~/.cache/mbx/actions`, and the manual
  `mbx setup --yes` call with `setup-mbx` (`auth: oidc`). Note that open
  [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177) edits only
  `bench`'s reporting step.
- In `v4l2`, `reference`, and `windows`: add `setup-mbx` (`auth: oidc`). Guard
  `reference`'s `setup-mbx` step with `if: runner.environment != 'self-hosted'`
  so it applies only to hosted runs and never conflicts with
  [ci-public-async](/quest/m1/ci-public-async.md)'s runner-exported remote mbx
  setup regardless of which quest lands first. On Linux jobs, `flake.nix`'s
  `shellHook` already puts `$(dirname "$shim")` ahead of Nix's Cargo; on
  `windows`, verify `cargo` resolves to the mbx shim ahead of `rustup`'s
  `~/.cargo/bin`.
- Leave `.github/workflows/queue-build.yml` (`[self-hosted, public]`, which
  uses `backend: remote` with runner-exported credentials since
  [moq-dev/kodecs#228](https://github.com/moq-dev/kodecs/pull/228), not
  `setup-mbx` OIDC), `.github/workflows/release.yml`
  (publish credentials, no cache by design) and
  `.github/workflows/fuzz.yml` (nightly ASan `cargo-fuzz`) unchanged.
- Verify on the first migrated Nightly run (or `workflow_dispatch`) that
  `Check the mbx cache` passes and builds hit the remote cache on every hosted
  Nightly job (if [ci-public-async](/quest/m1/ci-public-async.md) has already
  moved `reference` on `main` to `self-hosted`, verify `reference`'s OIDC path
  via a non-`main` branch `workflow_dispatch` run, and confirm the `main`
  `self-hosted` run skips `setup-mbx`); report any action issues on
  `kixel-ai/quest`.

## Closes

- [#217](https://github.com/moq-dev/kodecs/issues/217)

## Related

- [Run async x86 Linux CI jobs on self-hosted public-async runners](/quest/m1/ci-public-async.md) - moves `reference` on `main` to self-hosted `public-async`, where it uses runner-exported remote mbx and keeps `setup-mbx` OIDC for hosted fallback runs
