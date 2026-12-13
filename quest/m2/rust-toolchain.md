# [S] Align kodecs with MoQ's Rust 1.100 build toolchain

## Goal

kodecs and moq-dev/moq use the same Rust build toolchain and share mbx artifacts
after the move to Rust 1.100 or newer. The published libraries still support
Rust 1.91.

## Plan

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Move from `m1` to `m2` because this waits on `moq-dev/moq`'s
  `quest/m4/rust-1-100.md` (rejected: keeping in `m1`).

Check the root `rust-overlay` input before changing the pin. At the
[dependency audit](https://github.com/moq-dev/kodecs/pull/290) it stopped at
1.100.0, even though Quest's own overlay already provided 1.100.1. Update
the root input if the [Verus upgrade](/quest/m2/verification/verus.md)
hasn't already made the target toolchain available.

Rust 1.100 fixes an ARMv7 floating-point baseline regression and changes Cargo's
intermediate artifact layout. Verify the cache restores artifacts across the two
repos after the synchronized bump. Compare Cargo's
[`unused_dependencies` lint](https://doc.rust-lang.org/releases.html#version-11000-2026-11-12)
with `cargo shear` across feature and target-specific dependencies. Replace the
standalone check only if Cargo catches the same unused declarations and the
manifest still works at the library MSRV. Verify a consumer can resolve and
build each crate on kodecs's declared `rust-version` (currently Rust 1.91 in
workspace `Cargo.toml`; any MSRV increase, such as matching `moq-dev/moq`'s
`quest/0.22.x/rust-1-96-msrv.md`, is a separate kodecs decision and must not be
silently assumed during this build-toolchain bump).

## Waiting

- moq-dev/moq: update the build toolchain on `main` to Rust 1.100.1 or newer. Check `rust-toolchain.toml` and carry the same pin here.
