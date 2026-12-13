# [S] Deny panicking lints in kodecs-pipewire

## Goal

`kodecs-pipewire` parses bytes from the PipeWire daemon (SPA PODs over its
native protocol) but, unlike `kodecs-mpegts`, does not deny
`clippy::unwrap_used`, `clippy::expect_used`, `clippy::panic`,
`clippy::indexing_slicing`, and `clippy::arithmetic_side_effects` outside
tests. Deny them crate-wide, rewriting the code they flag, so a hostile or
buggy daemon cannot panic the caller. The `spa_pod` fuzz target added in
[moq-dev/kodecs#286](https://github.com/moq-dev/kodecs/pull/286) checks the
POD decoders dynamically; this makes the rest of the crate hold the same line
statically.
