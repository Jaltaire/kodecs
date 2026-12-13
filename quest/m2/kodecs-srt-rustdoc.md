# [M] Document the kodecs-srt public API

## Goal

An SRT driver can run the listener and connection state machines from the
Rust API docs. Every public export has documentation, and `just check`
catches new gaps.

## Plan

The [docs audit](https://github.com/moq-dev/kodecs/pull/289) left 246
`missing_docs` warnings. Start with `listener::Input`, `listener::Action`
and `connection::DuplexConnection`. Describe which results the driver must
report, when to deliver timers, and how errors affect connection lifetimes.
Cover the packet types, option units and validation errors as well.

Enable `#![warn(missing_docs)]` and verify with `just check` and `just test`
including the `fuzz` feature.
