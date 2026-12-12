# [S] Run async x86 Linux CI jobs on self-hosted public-async runners

## Goal

The eligible trusted async x86_64 Linux jobs in `.github/workflows/nightly.yml`
(`reference`) and `.github/workflows/fuzz.yml` (`fuzz` `kernels` target) run on
`azure-ci`'s self-hosted `[self-hosted, public-async]` runners on upstream
`main`, while falling back to GitHub's hosted Ubuntu runners on non-`main`
branches (fork runs remain skipped by each job's existing repository guard).
Each switched workflow's next `main` run completes on `public-async`, with
before-and-after durations reported and any job that hits a container
restriction kept hosted with the reason documented.

Non-goals: moving `nightly.yml`'s `v4l2` (requires `sudo modprobe vivid` and
`/dev/video*`), `bench` (timing measurement job), `windows`, or `kani` (deleted
by [drop-kani](/quest/m0/drop-kani.md)); moving `fuzz.yml`'s ten ARM targets;
or moving `release.yml` or future Nix cache publishing jobs
([nix-cache-publish](/quest/m0/nix-cache-publish.md)).

## Plan

Imported from [#243](https://github.com/moq-dev/kodecs/issues/243), following
the maintainer's policy decision in
[kixel-ai/dotfiles#993](https://github.com/kixel-ai/dotfiles/pull/993)
(2026-12-12) to run trusted public async x86_64 Linux jobs on `azure-ci`'s
low-priority `public-async` slots. `moq-dev`'s `public-async` runner group
already allowlists `moq-dev/kodecs/.github/workflows/nightly.yml@refs/heads/main`
and `moq-dev/kodecs/.github/workflows/fuzz.yml@refs/heads/main`.

- **Routing**: guard `runs-on` on upstream `main` so non-`main` branch
  `workflow_dispatch` runs keep using hosted runners instead of sitting queued
  for 24 hours (each job's existing `if: github.repository == 'moq-dev/kodecs'`
  continues to skip fork runs; keeping the repository term in `runs-on` matches
  `#243`'s routing snippet as defense-in-depth):
  - In `.github/workflows/nightly.yml` (`reference`):
    ```yaml
    runs-on: ${{ github.ref == 'refs/heads/main' && github.repository == 'moq-dev/kodecs' && fromJSON('["self-hosted","public-async"]') || 'ubuntu-latest' }}
    ```
  - In `.github/workflows/fuzz.yml` (`fuzz`):
    ```yaml
    runs-on: ${{ matrix.target == 'kernels' && (github.ref == 'refs/heads/main' && github.repository == 'moq-dev/kodecs' && fromJSON('["self-hosted","public-async"]') || 'ubuntu-24.04') || 'ubuntu-24.04-arm' }}
    ```
- **Nix setup**: guard `cachix/install-nix-action` with
  `if: runner.environment != 'self-hosted'` in `nightly.yml` (`reference`) and
  `fuzz.yml` (`fuzz`), because `mq-async` is a NixOS guest that already ships
  Nix and the shared public daemon (matching `queue-build.yml`, which calls
  `nix develop` directly). Confirm on the first `public-async` run that Nix
  substitutes from `nix.moq.dev` rather than building FFmpeg/x264/OpenH264 from
  source (or set `NIX_CONFIG` if `accept-flake-config` is needed).
- **mbx on `reference`**: on `self-hosted`, wire `reference` to the guest's
  remote mbx store (which configures `scheduler.priority = "low"` so async
  compiles yield permits to merge-queue builds) by reusing
  `.github/workflows/queue-build.yml`'s `jdx/mr-boxington-action`
  (`backend: remote`), `Prepare the cache` (cleans `$RUNNER_WORKSPACE` on mbx
  version bumps and checks `gc.auto = false`), and `Cargo shim`
  (`mbx setup --yes`) steps, each guarded with
  `if: runner.environment == 'self-hosted'`. If
  [ci-setup-mbx](/quest/m1/ci-setup-mbx.md) has already added `setup-mbx`
  (`auth: oidc`) to `reference`, ensure that step is guarded with
  `if: runner.environment != 'self-hosted'` so only hosted fallback runs use
  OIDC (and `ci-setup-mbx` applies the same guard if it lands later).
- **Jobs kept hosted**:
  - `nightly.yml` `v4l2`: loads `vivid` via `sudo apt-get` / `sudo modprobe vivid`
    and writes `/dev/video*`, which the `mq-async` container does not grant.
  - `nightly.yml` `bench`: timing/benchmark measurement job.
  - `nightly.yml` `windows`: Windows leg.
  - `nightly.yml` `kani`: untouched because [drop-kani](/quest/m0/drop-kani.md)
    deletes it.
  - `fuzz.yml` non-`kernels` targets: ARM (`ubuntu-24.04-arm`).
- **Verification**:
  - Run `actionlint` and `nix develop --command just ci`, and test the hosted
    branch fallback with `workflow_dispatch` on the PR branch before landing.
  - After merging to `main`, dispatch `nightly.yml` and `fuzz.yml` on `main`
    (or observe the next scheduled run), confirm `reference` and `fuzz (kernels)`
    run on `azure-ci-moq-dev-public-async-*`, verify `actions/cache/restore` on
    `~/.cache/kodecs` and ASan/libFuzzer inside `mq-async`'s container (keeping
    `fuzz (kernels)` hosted with the reason documented if a container
    restriction blocks ASan), and report before-and-after durations (hosted
    baseline on 2026-12-12: `Reference decoders` 10m 14s, `Fuzz (kernels)` 6m
    29s). Update workflow header comments where they say all jobs run on
    GitHub's hosted runners.

## Waiting

- kixel-ai/dotfiles: [kixel-ai/dotfiles#994](https://github.com/kixel-ai/dotfiles/pull/994)
  merges and deploys `mq-async` on `azure-ci` so `public-async` runners are
  online for `moq-dev` (the `public-async` runner group and workflow allowlist
  already exist, but its three `azure-ci-moq-dev-public-async-*` runners are
  offline until `#994` lands). Check that
  `gh pr view 994 -R kixel-ai/dotfiles --json state --jq .state` prints
  `MERGED` and
  `gh api orgs/moq-dev/actions/runners --paginate --jq '[.runners[] | select(.name | startswith("azure-ci-moq-dev-public-async")) | select(.status == "online")] | length'`
  is greater than `0`.

## Closes

- [#243](https://github.com/moq-dev/kodecs/issues/243)

## Related

- [Remove Kani proofs and Nightly Kani job](/quest/m0/drop-kani.md) - deletes Nightly's `kani` job, so this quest leaves `kani` untouched
- [Adopt kixel-ai/quest's shared setup-mbx action on Nightly](/quest/m1/ci-setup-mbx.md) - adds OIDC `setup-mbx` to hosted Nightly jobs; `reference` uses runner-exported remote mbx on `self-hosted` and OIDC only on hosted fallback
