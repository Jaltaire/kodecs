# [M] Add kodecs-opus two-tier SIMD oracle, kernel microbenches, and encoder scratch fixes

## Goal

Establish a two-tier verification oracle in `kodecs-opus-harness` (bit-exact
scalar reference plus tightened SIMD tolerance/quality checks), add per-kernel
`swole` microbenchmarks, fix missing `#[inline(always)]` on AVX2 callees, and
eliminate per-band/per-frame encoder scratch zeroing so Opus SIMD optimization
can proceed safely.

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Define a two-tier oracle now: keep a selectable bit-exact scalar reference
  checked bit for bit against C `Build::Scalar`, alongside a fast SIMD mode
  checked with tightened numerical/perceptual bounds so FMA and reassociated
  CELT MDCT/FFT optimizations are unblocked (rejected: deferring a tolerance
  oracle until bit-exact SIMD plateaus).

Implementation:

- **Two-tier oracle in `kodecs-opus-harness`**:
  - Keep the scalar tier (`Implementation::KodecsOpusScalar`, through
    `kodecs_opus::scalar`) checked bit for bit against `Build::Scalar` across
    all harness suites, and move the `Implementation::KodecsOpus` (AVX2) tier's
    bit-exact checks to the tolerance tier below once non-bit-exact
    FMA/reassociated SIMD kernels are introduced.
  - Tighten `kodecs-opus-harness/tests/simd.rs` beyond its current 60 dB
    clean-decode check: verify clean float SIMD decode at high SNR (target
    >= 120 dB vs `Build::Scalar`), exact `final_range` and `opus_compare` on
    all RFC 8251 vectors, packet loss/PLC parity, and SIMD encode parity
    (valid C libopus 1.6.1 decode, bitrate bounds, and `opus_compare`/SNR vs
    C `Build::Simd`). Update `kodecs-opus/README.md` to document the two tiers.
- **AVX2 inlining and encoder scratch wins**:
  - Cache `Isa::detect()` instead of re-probing per call in `celt/pitch.rs`,
    `celt/vq.rs`, and `silk/encoder/dsp.rs`; add `#[inline(always)]` to callees
    inside `Isa::run` (`Paths::copy_from`, `Samples::copy_from`,
    `lpc::analysis_filter`, `pitch::inner_prod`, `silk/fixed.rs` helpers) and
    route `encoder/mlp.rs` (`gemm_accum`) through `Isa::run`.
  - Hoist per-band scratch buffers out of `bands::quant_all_bands` and track
    written lengths in `celt/coder.rs`'s `Snapshot` instead of zeroing ~7.5 KB
    per band; keep the pre-pass `ch.nsq` checkpoint in
    `silk/encoder/frame.rs` (since pass 0 mutates `ch.nsq` before checking the
    bit budget) and defer only the 1,275 B `ec_buf_copy` candidate output
    scratch space until a retry or CBR needs it.
- **Per-kernel `swole` microbenchmarks**:
  - Add microbenchmarks for `mdct` (forward/backward), `fft`, `pitch_xcorr`,
    `pvq_search`, `nsq_del_dec`, `resampler`, `comb_filter`, and `gemm_accum`
    so `swole sim` verifies instruction-count wins and confirms LLVM vectorizes
    `Isa::Avx2` over `Isa::Baseline`.

## Required

- [Opus decode scratch](/quest/m1/kodecs-opus-decode-scratch.md) - lands the decode scratch refactor first to avoid conflicts in `kodecs-opus`
