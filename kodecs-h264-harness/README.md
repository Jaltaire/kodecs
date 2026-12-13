# kodecs-h264-harness

Checks H.264 decoders bit for bit against the ITU-T H.264.1 conformance streams, and H.264
encoders against their own reconstruction, for kodecs-h264. Unpublished.

- [`conformance.txt`](conformance.txt) lists every conformance stream in kodecs-h264's scope
  (Baseline, Main, and High; progressive, 8-bit, 4:2:0, one slice group). Each one's archive
  is an `h264-<stream>` entry in [`inputs.txt`](../inputs.txt), which `just fetch` downloads
  from the ITU once (1.6 GB) into the shared input cache; a bare `cargo test` fails until it has.
- [`order.txt`](order.txt) lists each stream's output order as FFmpeg outputs it: every
  picture's access unit, counted from 0 in decoding order. kodecs-h264-reference's `order`
  example writes it, and its `ffmpeg` conformance test checks it.
- `conformance::Archive::check` decodes a stream through any `Decoder` and fails on the first
  picture that differs from the stream's reference output or whose id differs from
  `order.txt`'s, or on a wrong picture count.
- `tests/conformance.rs`, part of `just test`, checks that every stream stays `in_scope` and
  that kodecs-h264 decodes it bit for bit against its reference output. It also checks that
  the comparison catches a changed sample, a missing picture, zeroed ids, and two swapped ids.
- `benches/kernels.rs` times each of kodecs-h264's decoder kernels alone at every kernel set the
  CPU runs (`just bench -- -p kodecs-h264-harness --bench kernels`).

## Clips

`clip::bitstream` reads any stream the benchmarks decode: a conformance stream, or one of the
real camera and screen captures `clip::captures` lists, which say more about live 720p and 1080p
decoding than the conformance streams' QCIF and CIF. Each capture is a bare Annex B stream
without reference output, the input `clip-<name>` in [`inputs.txt`](../inputs.txt).
`just bench` and `just reference` fetch these clips automatically.

- The raw sources, `source-camera`, `source-screen`, and `source-slides`, are 60 frames each at
  1080p and 720p as y4m: frames 6500 to 6559 of "Tears of Steel", (CC) Blender Foundation |
  mango.blender.org, under CC BY 3.0, and screen captures of an editor and of slide changes
  recorded for them, under CC0 1.0. The encoders read all three; the decoder clips below come
  from the camera and screen sources.
  [`clips/sources.sh`](clips/sources.sh) made them. `just reference` and `just compression`
  fetch them automatically. Run `just fetch` before benchmarking encoders with `just bench`.
- [`clips/encode.sh`](clips/encode.sh) encodes each as live streams at Baseline 720p, Baseline
  1080p with many slices, Main 720p, and High 1080p with B-frames, with x264 (which re-encodes
  byte for byte from the `.#clips` shell's pinned x264 on x86-64 Linux, though not on aarch64
  macOS), NVENC, VideoToolbox, and VA-API on AMD and Intel. Apple's hardware encoder ignores
  the slice size limit, so VideoToolbox's 1080p Baseline streams code one slice.
- [`clips/upload.sh`](clips/upload.sh) uploads them to the public B2 bucket `kodecs-moq-dev`,
  under their sha256, and prints their `inputs.txt` lines.

Every decoder sits behind the `Decoder` trait, fed one access unit at a time, split from the
stream by `access_units` as 7.4.1.2.3 and 7.4.1.2.4 say. `kodecs::Kodecs` puts kodecs-h264's
own decoder behind it, and `tests/conformance.rs` checks that it matches every conformance
stream, each of which keeps to its tools (`in_scope`).

OpenH264 and FFmpeg, the reference decoders, live in
[`kodecs-h264-reference`](../kodecs-h264-reference), which the merge queue only lints, never testing.

## Encoders

`Encoder::send` takes a frame and a key-frame request. Each access unit comes out in chunks
as its bytes become final. The last chunk includes the reconstruction when available.

- `source::Source` reads the raw sources above, each at 1080p and 720p, as I420 frames.
- `encode::encode` collects a stream, `encode::decode` decodes it through any `Decoder`, and
  `encode::compare` fails on the first picture that differs, bit for bit.
- `encode::Settings` selects all-intra or P pictures between IDRs at the first frame and each
  key request. Both modes disable B frames and lookahead. `encode::Rate` selects a fixed QP
  or a target bitrate with a one-frame rate buffer where available.
- `kodecs::Encoder` puts kodecs-h264's encoder behind the trait, I and P pictures at a fixed QP on
  one thread, with its reconstruction. It refuses a bitrate, since kodecs-h264's rate buffer is
  a second long, not one frame.
- `metrics::quality` measures PSNR (Y, Cb, Cr weighted 6:1:1) and luma SSIM against the source,
  and `metrics::bd_rate` the Bjøntegaard delta rate between two curves, interpolating each with a
  monotone piecewise cubic over its efficient points.

The reference encoders, x264 and OpenH264, and VMAF live in
[`kodecs-h264-reference`](../kodecs-h264-reference).
