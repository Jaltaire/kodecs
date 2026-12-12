# [L] Audit invariants

## Goal

Audit repository invariants, Verus proofs, differential harnesses, and hardware/vivid test coverage, plan follow-up verification work, and update the baseline for the next run.

## Plan

- On Linux, run `just verify` against `kodecs-h264/verify`, which shares the
  published crate's source for the parser, reference-picture, and kernel-call
  proofs. The motion-compensation proof covers the caller's memory footprint.
  Kernel outputs have separate differential tests.
- Exercise NVENC ownership on Linux with `just nvidia`, including both NVENC
  and NVDEC tests. Check mmap capture restart and timeout recovery with
  `just v4l2` on vivid.
- Compare the safe Rust Opus implementation against the pinned C libopus in
  the harness and check what Miri covers in the current code. For RTMP, feed a
  single chunk reader the writer's packets in send order, including empty
  bodies, changes of chunk size, timestamp wrap, and dropped media.
- These libraries keep stream state in memory. Recheck that assumption if a crate gains a persistent store.
- Use the coverage results from the latest completed [code audit](/quest/m2/audit-code.md#test-coverage) for changes in what the suite exercises.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Move from `m3` to `m2` alongside the other recurring audits (rejected: leaving in `m3`).

## Role

- advice

## Hosts

- linux - Verus (`just verify`), NVIDIA hardware tests (`just nvidia`), and `vivid` (`just v4l2`) require a Linux host with an NVIDIA GPU and the `vivid` kernel module

## Scheduled

- 2026-12-09 - one week after the previous run
