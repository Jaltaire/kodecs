# [M] Stop a late SRT conclusion displacing a newer caller

## Goal

A conclusion from a caller process that restarted, arriving late, never takes
`MultiplexListener`'s address from the newer caller it already answered, so a
reordered datagram can't orphan a freshly opened connection.

## Plan

The [listener history model](https://github.com/moq-dev/kodecs/pull/309)
found it in five events: caller A concludes, restarts from the same address as
caller B, B is accepted, then A's delayed conclusion arrives. The listener never
answered A, so it never retired A, and A's cookie is still valid. It replaces
B's open session. B's media then reaches a session with another socket id and is
dropped as unsolicited until B idles out and redials. The listener can't tell
that conclusion from a genuine restart, because both carry valid cookies and
new identities.

`a_late_conclusion_from_an_unanswered_caller_displaces_a_newer_one` in
`kodecs-srt/src/listener/model.rs` pins today's behavior. The fix turns it
into a rule of the `handshakes` model.

Decided 2026-12-13 (maintainer, /quest-run): key sessions by caller identity.
Each caller at an address gets its own session, routed by the listener socket id
its packets carry, as libsrt does, and a replaced caller idles out instead of
being displaced. `CALLERS_PER_ADDRESS` still bounds memory, though the driver may
hold two live connections per address. Rejected: guarding recently heard
sessions, and documenting the limit.
