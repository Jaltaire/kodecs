# [L] Audit invariants

## Goal

Audit repository invariants, Verus proofs, differential harnesses, and hardware/vivid test coverage, plan follow-up verification work, and update the baseline for the next run.

## Plan

Baseline from the [2026-12-13 audit](https://github.com/moq-dev/kodecs/pull/298)
of [main](https://github.com/moq-dev/kodecs/commit/5c783a5c9315f9b8d6be13c1e82948c2014a0170).

- Run `just verify` on Linux. Verus verified 407 items in `kodecs-h264/verify`
  against the crate's own syntax and decoder sources. Check the proof boundary
  in `decode/mod.rs` and `decode/mc.rs`. It covers the parsers including CAVLC,
  picture sizing, reference management and the caller's memory footprint for
  motion compensation. CABAC and kernel outputs rely on tests.
- Check all available motion compensation kernel sets against the 99 ITU streams in
  `kodecs-h264-harness`. The `kernels` fuzz target compares against scalar Rust
  with guard pages around the buffers. `just reference` replays the FFmpeg
  comparisons for H.264 pictures and H.265 independent slice headers.
- Compare both Rust Opus tiers bit for bit with pinned scalar C libopus 1.6.1.
  The harness also checks C SIMD with the rounding tolerance in `Oracle::Close`.
  Require equal sample counts even for concealment and silence. Check final
  ranges per packet and use `opus_compare` on the RFC 8251 vectors' PCM.
- Feed one RTMP reader the writer's packets in order. The dropped-video test
  skips a packet before a chunk size change, then crosses timestamp wrap with
  an empty body. Check the independent writer in `rtmp_chunk` too. SRT's
  bounded `kla` models cover key rotation, shutdown and retransmission.
  Compare the seeded loss simulations with `just interop` against FFmpeg and
  libsrt. At this baseline the live tests drop a single media datagram from
  external senders. [Broader loss recovery](https://github.com/moq-dev/kodecs/pull/291)
  is separate.
- Run `just nvidia` on hardware. Three NVENC tests exercise held-frame refusal,
  successful encoding, failed submissions and end-of-stream cleanup. The
  NVDEC test checks driver symbols only. Check `just vaapi` on Intel or AMD
  where available. The mock exercises surface ownership without a GPU.
- Check `just v4l2` on vivid. All four tests passed in the hosted
  [V4L2](https://github.com/moq-dev/kodecs/actions/runs/49099172648/job/151033100574)
  and [sanitizer](https://github.com/moq-dev/kodecs/actions/runs/49099172648/job/151033100565)
  jobs with the same `kodecs-v4l` sources. They exercise format negotiation,
  mmap restart, timeout recovery and exclusive queue ownership.
- Check `just miri` for offline ALSA, PipeWire, VA-API and NVENC coverage.
  Opus's one unsafe call dispatches to AVX2 after feature detection and runs
  outside Miri. `just sanitize` covers live PipeWire, ALSA and vivid. Compare
  the 19 targets in `.github/workflows/fuzz.yml` with their regression tests.
- These libraries keep stream state in memory. Recheck if a crate gains a
  persistent store. Use the latest [code audit](/quest/m2/audit-code.md#test-coverage)
  for line coverage. Its 2026-11-30 figures predate the H.264 parser and
  Opus rewrites and exclude hardware and vivid.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Move from `m3` to `m2` alongside the other recurring audits (rejected: leaving in `m3`).

## Role

- advice

## Hosts

- linux - run Verus and NVIDIA tests here and check vivid locally or in the hosted Nightly on matching sources

## Scheduled

- 2026-12-20 - one week after the previous run
