# [XS] crates.io trusts kodecs's release workflow for kodecs-pipewire

## Goal

`kodecs-pipewire` has a crates.io trusted publisher for `moq-dev/kodecs`,
workflow `release.yml`, and environment `publish`, so kodecs's releases can
publish it via OIDC rather than `CARGO_REGISTRY_TOKEN`.

## Plan

The crate lands with a `[[package]]` entry for `kodecs-pipewire` setting
`release = false` in `.release-plz.toml` so automatic releases skip it.

## Waiting

- Maintainer (action): after the complete crate, its soundness fixes, and its
  pre-publish review fixes land, publish its first version from the landed tree
  with a short-lived token. Add its crates.io trusted publisher (repository
  `moq-dev/kodecs`, workflow `release.yml`, environment `publish`) and verify
  it on the crate's Settings page. Then remove the `release = false` entry so
  the workflow can publish subsequent versions.

## Required

- [Channel and soundness](/quest/m1/kodecs-pipewire-channel-and-soundness.md) - fixes the blocking-pipe deadlock, `Buffer::metadata` NULL check, deferred teardown, and `Stream::set_error(&self)` before 0.1.0 publishes
