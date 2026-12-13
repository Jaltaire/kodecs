# [XS] Replace raw Sample in kodecs-mpegts Demux::pcrs before 0.1.0

## Goal

`kodecs-mpegts`'s `demux::Pcr` exposes the raw 42-bit PCR (`raw: u64`) and its
reference byte offset (`at: u64`) directly instead of wrapping them in
`clock::Sample`, so `Sample` exclusively represents unwrapped monotonic 27 MHz
ticks for `locate()` and callers cannot silently pass raw PCRs across a 33-bit
wrap before `kodecs-mpegts 0.1.0` publishes. Non-goals: pulling
[consolidate](/quest/m2/kodecs-mpegts/consolidate.md)'s full `ProgramClock`
refactor ahead of `0.1.0`.

## Plan

Culprit PR: [moq-dev/kodecs#249](https://github.com/moq-dev/kodecs/pull/249)
(carried over from `moq-mux`'s extraction). `clock::Sample` documents `ticks`
as an unwrapped 27 MHz PCR and `clock::locate()` uses `b.ticks.checked_sub(a.ticks)`
assuming monotonic unwrapped values, while `Demux::next` constructs
`Pcr { sample: Sample { at, ticks } }` using raw wrapped `pcr(pkt)`. Passing
demux samples across a valid 33-bit PCR wrap makes `locate()` return `None`.

Downstream impact: `kodecs-mpegts 0.1.0` is unpublished
([trusted-publisher](/quest/m1/kodecs-mpegts/trusted-publisher.md)), and
`moq-dev/moq`'s adoption quest (`quest/0.22.x/kodecs-mpegts.md`) already feeds
`Demux::pcrs` values into raw-PCR methods (`place_pcr`, `si.pcr`), so fixing
`Pcr` before `0.1.0` breaks no published consumer and avoids an immediate
`0.2.0` breaking bump.

Settled (2026-12-12, `/quest-plan`):

- ✅ Flatten raw PCR fields onto `demux::Pcr` as `pub at: u64` and
  `pub raw: u64` before publishing `0.1.0` (rejected: adding a distinct
  `RawSample { at, raw }` wrapper struct; deferring the fix to
  `m2/kodecs-mpegts/consolidate.md` and publishing `0.1.0` with raw PCRs in
  `Sample`).

Implementation:

- In `kodecs-mpegts/src/demux.rs`, replace `Pcr`'s `pub sample: Sample` field
  with `pub at: u64` (reference byte offset `offset + PCR_OFFSET`) and
  `pub raw: u64` (raw 42-bit PCR in 27 MHz ticks, matching `Placement::pcr(raw, at)`
  and `ReleaseClock` naming), and drop the unused `Sample` import in `demux.rs`.
- Update `kodecs-mpegts/src/demux/test.rs` to read `cached.raw` and `cached.at`,
  and add a regression test feeding two `Demux::pcrs` observations across a
  valid 33-bit PCR wrap through `Placement::pcr(pcr.raw, pcr.at)` and asserting
  `locate()` interpolates the exact unwrapped midpoint across the wrap.
- Verify `nix develop --command just ci` passes.

## Related

- [Consolidate kodecs-mpegts](/quest/m2/kodecs-mpegts/consolidate.md) - later unifies `ProgramClock` across demux, placement, liveness, health, and SI
