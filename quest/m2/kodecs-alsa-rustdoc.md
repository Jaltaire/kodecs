# [M] Document the kodecs-alsa public API

## Goal

Capture and playback clients [migrating to 0.2](/kodecs-alsa/MIGRATE.md)
can configure, start and recover PCM streams using the Rust API docs.
Every public export has documentation, and `just check` catches new gaps.

## Plan

The [docs audit](https://github.com/moq-dev/kodecs/pull/289) found 126
`missing_docs` warnings on Linux, 100 in `src/pcm.rs`. Explain units, blocking
behavior, and the state changes that distinguish `drop`, `drain`, `prepare`
and `recover`. Cover device enumeration and the variants emitted by
`alsa_enum!` too. The generated FFI table is private.

Enable `#![warn(missing_docs)]` and verify with `just check` and `just test`
on Linux, including the null PCM tests.
