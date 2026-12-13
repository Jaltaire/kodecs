# [L] Beat ffmpeg's decoder on single-core speed

## Goal

Profile kodecs-h264 against ffmpeg's `h264` and OpenH264 on the harness's benchmark
clips, and close the gap to ffmpeg, then pass it: SIMD and assembly kernels
for the hot paths, less control-code overhead, and memory layout. Each change
keeps output bit-exact and every proof passing, and reports its effect.

## Plan

- No fixed bar (maintainer, 2026-11-28): ffmpeg is the number to beat, and
  OpenH264 is the comparison for what kodecs-h264 replaces.
- Where the incumbents leave room, to check against profiles before relying on
  it: OpenH264's decoder kernels are mostly SSE2 and SSSE3 with little AVX2 and
  no AVX-512, and its NEON is basic; ffmpeg's H.264 kernels are mostly SSE2-era
  too. Recommended order: AVX2 and NEON for motion compensation, inverse
  transforms, and deblocking first (deblocking several edges per instruction
  at 256 bits), then AVX-512 where a host has it, then SVE2.
- Where [moq-dev/kodecs#202](https://github.com/moq-dev/kodecs/pull/202) left it
  (Apple M4, one core, swole wall time per 60-frame clip): kodecs-h264 runs 1.3
  (CAWP1_TOSHIBA_E, 132 ms against 99) to 2.3 (x264 Baseline 720p, 136 ms against
  58) times slower than ffmpeg, from 2.1 to 6.7 before it, and passes OpenH264 on
  CAWP1_TOSHIBA_E and the x264 Main screen capture. It added portable safe-Rust
  kernels the compiler vectorizes (luma and chroma motion compensation at every
  width, the deblocking filter's lines in lanes) checked against the Kani-proven
  scalar ones, fixed-width weighted prediction, and NEON and SSE2 only for the
  deblocking filter's byte transposes. Profiles (Instruments, x264 Main 720p): deblocking
  about 27% (half the per-edge filter, half bS and per-edge setup), CABAC 27%,
  motion compensation about 20% (the reference rows' loads lead, so prefetching
  is next there), transforms 7%; on CAWP1_TOSHIBA_E, CABAC's significance map
  alone is 28%. On x86_64 (Ryzen 9950X, loaded) the gap is wider, 1.8 to 5.3
  times, as the portable code gets only the baseline's SSE2 there. Next,
  recommended: AVX2 builds of the portable kernels chosen at startup, as `Kernels`
  chooses the assembly; a NEON and AVX2 edge filter over bytes, as ffmpeg's are,
  with bS for a whole macroblock at once; then CABAC's residual decoding and the
  4x4 transforms.
- Beyond kernels: CABAC residual decoding for high-bitrate streams, fewer
  branches in macroblock-type dispatch, and prefetching reference blocks a
  macroblock ahead.
- Find an AVX-512 host with `every-host` before that step; the planning host
  has none.
- Recommended: no frame threading (see the [epic](/quest/m1/kodecs-h264/decoder/README.md)).
  Slice threading only if real live streams carry multiple slices, which
  low-latency encoders often do.

## Hosts

- linux - x86_64 kernels (AVX2, AVX-512)
- macos - arm64 kernels (NEON)
