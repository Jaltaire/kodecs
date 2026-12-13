# [S] Add Nightly live RTMP/SRT interop, SRT simulation assertions, and RTMP benches

## Goal

Verify `kodecs-rtmp` and `kodecs-srt` against real wire peers (`ffmpeg` and
`srt-live-transmit`) in Nightly, strengthen stateful `kodecs-srt` simulation
invariants, and add missing `kodecs-rtmp` throughput benchmarks. Non-goals:
virtual-kernel ALSA (`snd-dummy`/`snd-aloop`) Nightly CI or `kodecs-srt`
`swole` benchmarks.

## Plan

Settled (2026-12-10, `/quest-plan` scope audit, updating 2026-12-07 plan):

- ✅ Keep live RTMP/SRT peer interop (`ffmpeg`, `srt-live-transmit`), stateful
  SRT simulation assertions, and RTMP benches in Nightly; drop virtual-kernel
  `snd-aloop` ALSA CI and `kodecs-srt` `swole` benches (rejected: maintaining
  virtual ALSA kernel-module CI for a frozen `kodecs-alsa` crate and adding SRT
  microbenchmarks without a profiling bottleneck).

Implementation:

- **Live RTMP and SRT interop (`just interop` + Nightly job)**:
  - `kodecs-rtmp`: test `ServerSession` (receiving from `ffmpeg -f flv`,
    serving to `ffmpeg -i`) and `ClientSession` (publishing to and playing from
    `ffmpeg -listen 1`), covering Enhanced RTMP, multi-chunk frames, extended
    timestamps, and rejection flows.
  - `kodecs-srt`: test caller and listener in both directions against
    `srt-live-transmit` (libsrt) and `ffmpeg` (plain and AES-128/192/256 with
    forced key rotation, loopback packet loss, IPv4 and IPv6, StreamID ACLs,
    and rejection reasons).
- **Stateful `kodecs-srt` simulation and `kodecs-rtmp` benchmarks**:
  - Upgrade `kodecs-srt/src/tests/simulator.rs` to assert `assert_bounded()`,
    wire round-trip equality, packet conservation, and NAK <= MSS on every step
    under Gilbert-Elliott burst loss, reordering, duplication, multi-packet
    messages, multiple key rotations + old-KM replay, simultaneous 31-bit
    `SeqNumber` and 32-bit `TimeStamp` rollover, clock drift, and
    `buffer_available == 0` recovery.
  - Add missing `ChunkSerializer` / `Handshake` / session media-frame
    throughput benches to `kodecs-rtmp/benches/`.

## Required

- [RTMP DoS and protocol](/quest/m1/kodecs-rtmp-dos-and-protocol.md) - fixes wire bugs before live FFmpeg interop
