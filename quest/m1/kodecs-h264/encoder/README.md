# The Constrained Baseline encoder

## Goal

`kodecs-h264`'s software `Encoder` serves as the native H.264 encoder behind
a WebCodecs-shaped `VideoEncoder`, the role rust2's Rust-native web types
give it ([kixel-ai/rust2#1676](https://github.com/kixel-ai/rust2/pull/1676),
its `quest/m3/web-types/video-encode.md`). Every stream it writes is
Constrained Baseline (CAVLC, one reference frame, no B frames or reordering),
decodes bit for bit to its reconstruction in kodecs-h264's, OpenH264's, and
FFmpeg's decoders, and puts key frames exactly where the caller asks.

Non-goals: competing with x264 on compression, intra refresh, sub-frame
output, multithreading, and High profile encoding.

## Plan

✅ Decided 2026-12-12 (maintainer, reversing the 2026-12-10 scope audit's
`drop-h264-encoder`): keep the encoder, its `kodecs-h264-harness` encode
modules, and `kodecs-h264-reference`'s x264, OpenH264-encoder, and libvmaf
lineup (rejected: deleting the encoder as planned on 2026-12-10). rust2's
native web types pick kodecs-h264 over vendored OpenH264 (a C++ toolchain,
outside Cisco's patent license) and per-platform hardware encoders, as they
pick kodecs-opus for audio
([#239](https://github.com/moq-dev/kodecs/issues/239)).

The work is what rust2's `video-encode` needs, in that order: P frames with
explicit key-frame requests, which it requires, then rate control to a target
bitrate, without which it reports a bitrate config as `NotSupported`.
Compression is reported on demand by `just compression` against x264 and
OpenH264; Nightly tracks decoder speed and latency only: the
encoder's speed and quality are not gated there
([#150](https://github.com/moq-dev/kodecs/issues/150), not planned 2026-12-12).
