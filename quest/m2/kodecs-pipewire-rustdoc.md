# [M] Document the handwritten kodecs-pipewire API

## Goal

Stream and registry clients of the [planned first release](/quest/m1/kodecs-pipewire-trusted-publisher.md)
can interpret callbacks, buffer lifetimes and SPA formats from rustdoc.
Every handwritten export has documentation, and `just check` catches new gaps.

## Plan

The [docs audit](https://github.com/moq-dev/kodecs/pull/289) found 452
handwritten `missing_docs` warnings on Linux, including 116 in
`src/spa/param/video/raw.rs`. Document the format constants with their
channel or plane layouts, and the stream, listener and registry APIs with
their ownership and callback constraints.

Enable `#![warn(missing_docs)]` with exceptions limited to the generated
`src/sys.rs` and `src/spa/sys.rs` modules. Run `just check` and `just test`
on Linux, including the PipeWire streaming tests.
