# [S] Cache the Nightly's Miri and Sanitizers builds

## Goal

The Nightly's Miri and Sanitizers jobs, added in
[moq-dev/kodecs#288](https://github.com/moq-dev/kodecs/pull/288), reuse
compiled work from Kixel Quest's shared mbx cache and substitute the flake's
`.#nightly` shell from nix.moq.dev, instead of building both from scratch every
night as they do today.

## Plan

Do as the Nightly's other Linux jobs (V4L2, Semver, Interop) do:

- Give `miri` and `sanitize` `id-token: write`, a full-history checkout
  (`fetch-depth: 0`, `filter: blob:none`) for an mbx cache writer, and the same
  pinned `kixel-ai/quest/.github/actions/setup-mbx` step with `auth: oidc`
  after the steps that only fetch. Drop the "takes no mbx cache" comments.
- Give `devShells.nightly` in `flake.nix` the default shell's shellHook lines
  that put `mbx setup`'s Cargo shim back ahead of the pinned toolchain, so
  `just miri`'s and `just sanitize`'s `cargo` reach the cache.
- Add `nightly` to the shells the
  [nix.moq.dev publish](/quest/m0/nix-cache-publish.md) pushes, or to its
  `Cache` workflow once that lands, so the nightly toolchain join is
  substituted rather than rebuilt.
- Measure a second scheduled run against the current one (job time and
  `mbx stats` hits). If mbx cannot cache `cargo miri` or `-Zbuild-std` builds,
  file the gap on mbx's repository and keep only what hits.

## Required

- [Publish kodecs's dev shells to nix.moq.dev](/quest/m0/nix-cache-publish.md) - the publish path `.#nightly` joins

## Related

- [Audit scheduled CI and cold builds](/quest/m2/audit-ci.md) - the recurring audit this cold build would surface in
