# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.2](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.4.1...kodecs-h264-v0.4.2) - 2026-12-13

### Fixed

- *(kodecs-h264)* let two major versions link into one binary ([#248](https://github.com/moq-dev/kodecs/pull/248))

### Other

- *(kodecs-h264)* 2.6 to 3.3 times faster decoding through vectorized portable kernels ([#202](https://github.com/moq-dev/kodecs/pull/202))
- Remove Kani proofs and Nightly Kani job ([#246](https://github.com/moq-dev/kodecs/pull/246))
- Enable clippy::allow_attributes workspace-wide ([#204](https://github.com/moq-dev/kodecs/pull/204))

## [0.4.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.4.0...kodecs-h264-v0.4.1) - 2026-12-07

### Added

- *(kodecs-h264)* encode Constrained Baseline I frames ([#180](https://github.com/moq-dev/kodecs/pull/180))
- `Decoder` decodes progressive 8-bit 4:2:0 High profile streams, including 8x8
  transforms and intra prediction, scaling matrices, and longer CAVLC level prefixes
  ([#195](https://github.com/moq-dev/kodecs/pull/195)).

### Changed

- A CABAC coefficient level of +32768 now fails with `Error::Range`.

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.3.3...kodecs-h264-v0.4.0) - 2026-12-07

### Added

- *(kodecs-h264)* [**breaking**] decode with no added latency through a unit handle: frames out at their last macroblock, slices decoded as their bytes arrive ([#176](https://github.com/moq-dev/kodecs/pull/176))

### Fixed

- *(kodecs-h264)* refuse pictures output out of POC order ([#179](https://github.com/moq-dev/kodecs/pull/179))

### Other

- *(ci)* pin mbx 2.0.0 ([#190](https://github.com/moq-dev/kodecs/pull/190))

### Changed

- **Breaking:** `Decoder::decode` is gone. `Decoder::unit(tag)` returns a `Decoding` handle that
  takes a NAL unit whole (`finish_with`) or as its bytes arrive (`push`, then `finish`), and
  hands out pictures as they become ready (`next_picture`). See [MIGRATE.md](MIGRATE.md).
- A picture is output at its last macroblock, before its unit ends, and a stream that declares
  `max_num_reorder_frames` or uses picture order count type 2 is output once it has reordered
  that much, rather than when the buffer fills. A stream that reorders more than it declares
  fails with `Error::Order`.

## [0.3.3](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.3.2...kodecs-h264-v0.3.3) - 2026-12-05

### Other

- Fix the h264-reference encode tests and cut duplicate spec copies and fake codecs from the H.26x tests ([#158](https://github.com/moq-dev/kodecs/pull/158))

## [0.3.2](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.3.1...kodecs-h264-v0.3.2) - 2026-12-05

### Other

- Prove the scalar kernels equal the spec with Kani, and fuzz the SIMD kernels ([#142](https://github.com/moq-dev/kodecs/pull/142))
- Decode Main profile: CABAC, B slices, and weighted prediction ([#141](https://github.com/moq-dev/kodecs/pull/141))

### Added

- `Decoder` decodes progressive 8-bit 4:2:0 Main profile streams: CABAC, B slices with spatial
  and temporal direct prediction, and implicit and explicit weighted prediction.

### Changed

- `Decoder` fails with `Error::Range` on scaled coefficients beyond 16 bits (8.5.12.1), which
  it used to decode.

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.3.0...kodecs-h264-v0.3.1) - 2026-12-04

### Other

- Decode Constrained Baseline ([#130](https://github.com/moq-dev/kodecs/pull/130))

### Added

- `Decoder` decodes progressive 8-bit 4:2:0 Constrained Baseline streams (CAVLC, I and P
  slices, deblocking, and reference picture management with the sliding window and memory
  management commands) into `Picture`s, whose `plane` returns each cropped `PlaneRef`. It
  decodes the base layer of SVC and MVC streams.
- `Error::Reference` for a missing or excess reference picture, and `Error::Incomplete` for a
  picture whose slices are missing or out of order.

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.2.2...kodecs-h264-v0.3.0) - 2026-12-04

### Added

- *(kodecs-h264)* [**breaking**] parse 0.1's scope again and check decoder scope apart ([#118](https://github.com/moq-dev/kodecs/pull/118))

### Changed

- **Breaking:** the parsers take what 0.1's did again: field pictures and MBAFF, 4:0:0 to 4:4:4, bit depths up
  to 14, transform bypass, SP and SI slices, data partition A, levels Table A-1 lacks, and
  streams over their level's DPB and side limits. `Sps` and `SliceHeader` carry the new fields,
  and `SliceType` adds `Sp` and `Si`. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** `Unit::Sps` and `Unit::Pps` carry the stored `Arc<Sps>` and `Arc<Pps>`, and
  `Unit::Slice { nal, header, sps, pps }` its NAL header and the sets its header parsed against. `Parser::sps` and
  `Parser::pps` return `&Arc`s.
- An SPS that can't read a stored PPS naming its id keeps the PPS for the next SPS that can,
  rather than dropping it.

### Added

- `Sps::check_decoder_scope` refuses what a progressive 8-bit 4:2:0 decoder can't decode, which
  the parsers no longer refuse for it. A decoder checks it on each slice's `Arc<Sps>`.

## [0.2.2]

### Added

- `split_annex_b` splits the next unit off an Annex B stream, for a codec that parses its own
  NAL unit header, such as kodecs-h265.

### Changed

- `Nalu::next` skips empty units and units whose header `Nalu::new` refuses, instead of
  returning `Err(Range)` for them, so its error means the stream holds no more.
  `Parser::next` skips empty units but still returns `Err(Range)` for a refused header, which
  may have been a replacement parameter set, and its other per-unit parse errors. See
  [MIGRATE.md](MIGRATE.md).

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.2.0...kodecs-h264-v0.2.1) - 2026-12-03

### Other

- document parameter set eviction in MIGRATE
- note parameter set eviction under Unreleased
- evict a parameter set whose replacement fails to parse

### Fixed

- `Parser` drops the stored SPS or PPS whose id a refused replacement names, so its
  slices fail with `Error::Missing` instead of using a stale set. A PPS survives its SPS
  being dropped and re-parses when the SPS returns.

## [0.2.0]

### Changed

- The crate root holds the progressive parsers, formerly `syntax`, and a writer and
  builders for them. Parsing covers progressive 8-bit 4:2:0 up to High profile, refuses
  input over its level's limits, and bounds raw NAL sizes; `SpsMetadata` reads catalog
  fields of any SPS. See [MIGRATE.md](MIGRATE.md).
- `Profile` and `Level` name every value, with `Unknown` for the rest, and type the SPS's
  `profile` and `level`. `Profile` adds the 4:4:4, scalable, multiview, and depth profiles.
- Licensed MIT OR Apache-2.0, as the derived code is gone.

### Removed

- The parser, builders, writer, and bit reader derived from cros-codecs, and the
  differential fuzz target that compared them with the new parsers.

## [0.1.0]

First release: H.264 NAL units, SPS (with VUI and HRD), PPS, and slice headers, parsed and
written. It starts from the cros-codecs parser and synthesizer moq-dev/moq's `moq-vaapi`
carried, and replaces `h264-reader` there.
