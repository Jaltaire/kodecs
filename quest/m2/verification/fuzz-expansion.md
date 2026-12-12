# [M] Expand nightly fuzz targets across codecs, protocols, and FFI parsers

## Goal

Close the highest-risk fuzzing blind spots across the workspace and wire every
new target into `.github/workflows/fuzz.yml`, replaying default-shell
regressions in `just test` and FFmpeg-backed regressions in `just reference`.

## Plan

Settled (2026-12-07, `/quest-plan`; updated 2026-12-10, `/quest-plan` scope audit):

- ✅ Run all new fuzz targets in Nightly (`fuzz.yml`), replaying default-shell
  regressions in `just test` and FFmpeg-backed regressions in `just reference`
  (keeping `just ci` fast and free of reference dependencies).
- ✅ Add no `h264_encode` fuzz target (rejected: encoder fuzzing). The
  encoder, kept on 2026-12-12, takes caller frames rather than untrusted
  bytes, and [P frames](/quest/m1/kodecs-h264/encoder/p-frames.md) adds a
  randomized encode-decode round trip in `just ci`.

Implementation:

- **`kodecs-pipewire` SPA POD fuzzer** (highest-risk un-fuzzed binary parser):
  fuzz `kodecs-pipewire/src/spa/pod/deserialize.rs` across arbitrary bytes,
  nested objects/structs/arrays/choices, and alignment edge cases.
- **`kodecs-opus-harness` encoder and x86_64 AVX2 fuzzing**:
  - Add an `opus_encode` differential fuzz target comparing `kodecs-opus`
    against C libopus 1.6.1 across random PCM, frame sizes, bitrates, signals,
    and mid-stream `set_bitrate`/`set_signal`/`set_dtx`/`reset`.
  - Run `opus_decode` and `opus_encode` on `ubuntu-24.04` (x86_64) in
    `.github/workflows/fuzz.yml` so `kodecs-opus`'s AVX2 kernels are actually
    fuzzed (currently `opus_decode` runs on ARM64, which always takes
    `Kind::Baseline`).
  - Expand `kodecs-opus-harness/src/fuzz.rs` (`decode`) to exercise `reset()`,
    `set_gain()` including `i16::MAX`, packet-0 loss, short `pcm` buffers, and
    7.1/8ch multistream mappings.
- **`kodecs-h265` differential fuzzing**:
  - Add an `h265_differential` fuzz target in `kodecs-h264-reference` (or a
    dedicated reference target) comparing `kodecs-h265` VPS/SPS/PPS/slice
    parsing against FFmpeg's HEVC parser, replaying regressions under
    `just reference`. Update the regression-replay comments in
    `.github/workflows/fuzz.yml` and `justfile` to name `just reference`
    alongside `just test` for FFmpeg-backed targets.
- **`kodecs-vaapi` mocked decode fuzzer**:
  - Fuzz `kodecs-vaapi`'s H.264 and H.265 Annex B -> DPB/RPS/POC/pic-param/
    slice-param pipeline against the offline `VaApi` mock to catch panics and
    integer overflows on hostile bitstreams.
- **`kodecs-rtmp` and `kodecs-srt` gaps**:
  - Add `rtmp_chunk` (interleaved round-trip) and `rtmp_handshake` fuzz
    targets, and expand `session` to cover `reject_*`, `stop_*`, Enhanced RTMP,
    `SetPeerBandwidth`, and `closeStream`.
  - Add `srt_caller` (`caller::Connect`) fuzz target, assert table-size bounds
    in `srt_listener`, and cover key rotation and `MediaDirection::Receive` in
    `srt_connection`.

## Required

- [VA-API soundness and mock](/quest/m1/kodecs-vaapi-soundness-and-mock.md) - provides the offline `VaApi` mock for the VA-API decode fuzzer
- [Opus robustness](/quest/m1/kodecs-opus-robustness.md) - fixes edge-case panics before fuzzing `opus_encode`
- [H.265 decouple and bounds](/quest/m1/kodecs-h265-decouple-and-bounds.md) - establishes bounded H.265 parsing before differential fuzzing
