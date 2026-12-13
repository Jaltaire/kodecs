# kodecs-h264

H.264 bitstream syntax for Rust: NAL units, sequence parameter sets with their
VUI and HRD, picture parameter sets, and slice headers, both parsed and written,
a decoder for streams up to High profile, and an encoder of Constrained
Baseline I and P frames.
The parsers take frames and fields (PAFF and MBAFF), 4:0:0 to 4:4:4, and bit
depths up to 14. `Sps::check_decoder_scope` tells a decoder whether a sequence
is progressive 8-bit 4:2:0 within its level.

- `Parser::new(max_bytes)` frames an Annex B stream (`next`) or takes one NAL
  unit (`parse`), keeps the stream's parameter sets, and parses slice headers
  against them, handing each slice the `Arc<Sps>` and `Arc<Pps>` it used. `Sps::parse` takes one SPS NAL unit, and `SpsMetadata::parse`
  reads the catalog fields of any SPS, keeping them when its VUI is damaged.
- `SpsBuilder`, `PpsBuilder`, and `SliceHeaderBuilder` build what the parser
  reads back. `Sps::write` and `Pps::write` append Annex B NAL units.
  `SliceHeader::write` returns the count of padding bits at the end of the
  header's final byte. Slice data starts at the first of those bits, or at the
  next byte when the count is zero.
- `BitReader` reads the Exp-Golomb syntax H.264 and H.265 share, and `escape`
  and `unescape` add and remove emulation prevention.
- `Decoder` decodes progressive 8-bit 4:2:0 up to High profile. It takes I, P,
  and B slices in order with CAVLC or CABAC, weighted prediction, 8x8 transforms
  and intra prediction, and scaling matrices. Feed it each NAL unit
  through the handle `unit` returns, whole with `finish_with` or in pieces as
  they arrive with `push` and `finish`, which decodes every macroblock each
  piece completes, and take each `Picture` ready
  for output with `next_picture`; `flush` releases the rest. A picture is ready
  at its last macroblock when the stream needs no reordering
  (`max_num_reorder_frames` of 0, or picture order count type 2). It matches every in-scope conformance stream bit for
  bit, decodes the base layer of an SVC or MVC stream by skipping the extensions'
  NAL units, and returns `Error::Unsupported` for unsupported tools such as
  interlacing. A damaged stream fails with another `Error`, never
  concealed, except that a picture goes out at its last macroblock, before the
  bytes after it are checked: damage there is reported after the picture, by the
  unit's later `push` or `finish`.
- `Encoder::encode(frame, key, out)` appends an 8-bit 4:2:0 frame as Annex B at
  the `encode::Rate` in `encode::Config`: a fixed QP, or a target bitrate held on
  average (`Variable`) or also within a one-second buffer (`Constant`), WebCodecs'
  `bitrateMode`s. Each frame's QP follows its predicted bits, so no frame is
  dropped. The first frame and each frame with `key`
  set start with the SPS, PPS and an IDR picture. Every other picture is a P
  picture predicted from the previous reconstruction. The encoder tries skip,
  16x16 motion compensation to quarter-pixel precision, and 16x16 and 4x4 intra
  prediction. It writes CAVLC, using `I_PCM` for macroblocks that overflow.
  `reconstruction()` returns the deblocked picture. Tests compare it bit for
  bit with this decoder, FFmpeg, and OpenH264.

`Decoder` and `Encoder` sit behind the default `decode` and `encode` features;
`default-features = false` leaves the syntax alone, as `kodecs-h265` takes it.

The parsers refuse malformed input, frames larger than their level allows, slice
groups, data partitions B and C, and the SVC and MVC extensions with an `Error`.
Verus proves they stay within the bounds the largest level sets, and that the
decoder's CAVLC macroblock parsers, reference picture management, and picture
sizing do too, and that every motion compensation kernel call meets its memory
contract; conformance streams and fuzzing check CABAC. The
[fuzz targets](https://github.com/moq-dev/kodecs/tree/main/kodecs-h264/fuzz)
check that every SPS, PPS, and slice header that parses writes back to the same
values, and that a stream decodes the same pushed in random pieces as whole.
The conformance streams decode bit for bit with every motion compensation kernel
set the CPU runs, which the `internals` feature names for this repository's
tests and per-kernel benchmarks, outside any semver promise.
[Migration notes](MIGRATE.md) cover each breaking release.

Licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT).
