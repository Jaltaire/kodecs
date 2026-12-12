# [S] Add kodecs-h264 cross-kernel conformance and decoder microbenchmarks

## Goal

Check every available `kodecs-h264` kernel set across conformance, fix
guard-page syscall overhead in `kernels` fuzzing, and add per-kernel `swole`
decoder microbenchmarks. Non-goals: expanding Verus or Kani proofs (Kani is
removed in [drop-kani](/quest/m0/drop-kani.md); Verus stays frozen on the
current surface) or encoder microbenchmarks (the [encoder](/quest/m1/kodecs-h264/encoder/README.md)
is measured on demand by `just compression` and `benches/encode.rs`).

## Plan

Settled (2026-12-10, `/quest-plan` scope audit, superseding the 2026-12-07 proof
expansion plan):

- ✅ Drop Kani refinement/High-profile proofs, Verus module expansion, and
  encoder microbenchmarks, keeping only cross-kernel conformance, `kernels`
  fuzzer guard-page reuse, and decoder microbenchmarks (rejected: expanding
  Kani and Verus across remaining decode modules).

Implementation:

- **Cross-kernel conformance & `kernels` fuzzer throughput**:
  - Expose a test-only `mc::Set` selector on `Decoder` so conformance tests
    exercise every `mc::Set` variant supported on the host (`Scalar`,
    `Intrinsics`, `Asm`, plus any portable set added by
    [H.264 decoder speed](/quest/m1/kodecs-h264/decoder/speed.md)) and assert
    bit-exact equality instead of testing only `Kernels::detect()`.
  - Reuse guard-page mappings inside `Guarded` in
    `kodecs-h264/fuzz/fuzz_targets/kernels.rs` when the buffer size fits,
    avoiding 3x `munmap`/`sysconf`/`mmap`/`mprotect` syscalls per fuzz
    iteration.
- **Per-kernel `swole` decoder microbenchmarks**:
  - Add `kodecs-h264/benches/` microbenchmarks for `BitReader`, `cavlc`,
    `cabac`, `mc` (all widths + chroma across sets), `transform` (4x4 & 8x8),
    `deblock`, `intra`, and `Plane::extend`.

## Related

- [H.264 decoder speed](/quest/m1/kodecs-h264/decoder/speed.md) - consumes these conformance checks and decoder microbenchmarks
