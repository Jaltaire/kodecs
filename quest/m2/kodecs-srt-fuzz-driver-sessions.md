# [S] Key the kodecs-srt fuzz listener driver's connections by session

## Goal

The `srt_listener` fuzz target's driver in `kodecs-srt/src/fuzz.rs` installs,
delegates to, and drops each connection by its whole `SessionId`, so an input
that restarts a caller from the same address drives both callers' connections
instead of handing the first caller's packets and drop to the second's.

## Plan

[moq-dev/kodecs#323](https://github.com/moq-dev/kodecs/pull/323) gave each
caller at an address its own `MultiplexListener` session, so a driver may hold
two connections per address. `handle` and `caller_session` still keep one
`Peer` per `SocketAddr` and look connections up by `session.0`. Keep the
handshake state a caller learns (cookie, listener socket id) per address, and
key installed connections by `SessionId`. Connections drop packets addressed to
another socket id, so today's harness loses coverage rather than reporting
false crashes. Regenerate any seed whose recorded exchange changes.
