# [S] Close kodecs-opus differential test and benchmark gaps

## Goal

Fill the remaining differential test and benchmark blind spots in
`kodecs-opus-harness` so Opus edge cases and SIMD optimizations are
continuously verified against C libopus 1.6.1. Non-goals: Kani or Verus proofs
for `kodecs-opus`, or a separate ITU-T H.265 conformance, non-fuzz FFmpeg
differential test suite, Verus, or benchmark harness (`kodecs-h265` stays
covered by unit tests and the `h265_differential` fuzz target in
[fuzz-expansion](/quest/m2/verification/fuzz-expansion.md)).

## Plan

Settled (2026-12-10, `/quest-plan` scope audit):

- ✅ Keep `kodecs-opus-harness` differential test and benchmark coverage; drop
  planned Opus Kani/Verus proofs and the H.265 conformance/FFmpeg/Verus/bench
  harness (rejected: keeping Opus formal proofs and H.265 conformance). Safe
  Rust plus bit-exact C libopus differential tests and fuzzing already cover
  `kodecs-opus`, and fuzzing covers `kodecs-h265`'s header parser.

Implementation:

- **`kodecs-opus-harness` coverage and benchmark gaps**:
  - Add differential tests for mid-stream `set_bitrate`, `set_signal`, and
    `set_dtx` mutations, `OPUS_GET_*` parity (`bitrate`, `in_dtx`, `lookahead`),
    error-parity checks for invalid `Decoder::new` / `Encoder::new` /
    `encode_float` / `decode_float` arguments, and synthetic test signals
    exercising pure sine tones (`tone_detect`), impulses, noise, DC offsets,
    hard-panned stereo, and phase-inverted stereo.
  - Extend decoder differential coverage to multistream at non-48 kHz sample
    rates, random/malformed multistream packets (truncated self-delimited
    streams, mismatched durations, 7.1/8ch mappings), positive/extreme gain
    with PLC/reset, loss at packet 0, PLC > 120 ms, and `Packet::parse_self_delimited`
    against C libopus.
  - Expand `kodecs-opus-harness/benches/opus.rs` to cover PLC/packet loss, DTX,
    `Signal::Auto`, short/long frame sizes (2.5 ms, 10 ms, 40 ms, 60 ms),
    stereo SILK/hybrid, and downsampled decode (8/16/24 kHz).
