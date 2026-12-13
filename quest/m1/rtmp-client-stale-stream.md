# [S] Keep a kodecs-rtmp client session alive after stopping a stream

## Goal

A `kodecs-rtmp` client that stops playing or publishing (`stop_playback`,
`stop_publishing`) while the server's `onStatus` or media for that stream is
still in transit keeps its session, instead of failing it with
`SessionInInvalidState`. Ordinary pipelining reaches this; the `session` fuzz
target's scripted seeds with answer modes 7, 8, and 25 in
[moq-dev/kodecs#286](https://github.com/moq-dev/kodecs/pull/286) show it.

## Plan

- Have the `Connected` client state remember the stream ids it deleted and
  ignore `onStatus` and media that arrive on them afterwards, failing only on
  ids it never created.
- Commit the fuzz seed inputs that hit it under
  `kodecs-rtmp/fuzz/regressions/session/`, and make the `session` body treat a
  session error after a stop as a failure.
