# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.8](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.7...kodecs-h265-v0.2.8) - 2026-12-13

### Other

- updated the following local packages: kodecs-h264

## [0.2.7](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.6...kodecs-h265-v0.2.7) - 2026-12-07

### Other

- move state machines to typestate and deduplicate shared patterns ([#199](https://github.com/moq-dev/kodecs/pull/199))

## [0.2.6](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.5...kodecs-h265-v0.2.6) - 2026-12-07

### Other

- updated the following local packages: kodecs-h264

## [0.2.5](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.4...kodecs-h265-v0.2.5) - 2026-12-05

### Other

- Fix the h264-reference encode tests and cut duplicate spec copies and fake codecs from the H.26x tests ([#158](https://github.com/moq-dev/kodecs/pull/158))

## [0.2.4](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.3...kodecs-h265-v0.2.4) - 2026-12-05

### Other

- updated the following local packages: kodecs-h264

## [0.2.3](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.2...kodecs-h265-v0.2.3) - 2026-12-04

### Other

- updated the following local packages: kodecs-h264

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.1...kodecs-h265-v0.2.2) - 2026-12-04

### Other

- updated the following local packages: kodecs-h264

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.0...kodecs-h265-v0.2.1) - 2026-12-03

### Other

- Share one Annex B splitter between kodecs-h264 and kodecs-h265 ([#104](https://github.com/moq-dev/kodecs/pull/104))

### Changed

- `Nalu::next` frames with kodecs-h264's `split_annex_b` and leaves the cursor after the unit
  it returns rather than at its header, and at the end of the stream after `NoStartCode`.
  `Nalu::new` drops anything after the header of an end of sequence or bitstream, as
  `Nalu::next` already did.

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.1.0...kodecs-h265-v0.2.0) - 2026-12-03

### Added

- *(kodecs-h264)* [**breaking**] write the clean syntax, delete the cros-codecs code, relicense

### Fixed

- address review of the kodecs-h264 relicense

### Other

- Merge main into h265 peek_id, reading ids through rbsp_prefix
- Describe every failure of the h265 peek_id readers
- Make kodecs-h265 parameter set peek_id public for callers

### Added

- `Sps::peek_id` is public and `Pps::peek_id` is new: the parameter set id that `Parser::parse_sps` and
  `Parser::parse_pps` drop when they refuse a base-layer unit, for a caller that caches parsed sets itself.

### Changed

- Reads through kodecs-h264 0.2, which refuses a parameter set holding a byte sequence
  7.4.1 forbids (`0x000000` to `0x000002`, or `0x000003` followed by a byte over 3) as
  `Error::Invalid("emulation_prevention_three_byte")`. A slice header still parses when
  such a sequence follows it in the slice data.

## [0.1.0]

First release: H.265 NAL units, VPS, SPS (with VUI and HRD), PPS, and slice segment headers,
parsed. It starts from the cros-codecs parser moq-dev/moq's `moq-vaapi` carried, and replaces
that one and `moq-mux`'s own SPS parser there.
