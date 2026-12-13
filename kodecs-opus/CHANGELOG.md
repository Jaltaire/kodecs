# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.9](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.8...kodecs-opus-v0.1.9) - 2026-12-13

### Other

- Enable clippy::allow_attributes workspace-wide ([#204](https://github.com/moq-dev/kodecs/pull/204))

## [0.1.8](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.7...kodecs-opus-v0.1.8) - 2026-12-12

### Other

- Stop multi-frame packets from latching kodecs-opus to mono ([#181](https://github.com/moq-dev/kodecs/pull/181))

## [0.1.7](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.6...kodecs-opus-v0.1.7) - 2026-12-07

### Other

- *(kodecs-opus)* close most of the bit-exact encode gap to SIMD libopus ([#192](https://github.com/moq-dev/kodecs/pull/192))

## [0.1.6](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.5...kodecs-opus-v0.1.6) - 2026-12-06

### Other

- Cut dead code and port-bringup tests from kodecs-opus and kodecs-rtmp ([#157](https://github.com/moq-dev/kodecs/pull/157))

## [0.1.5](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.4...kodecs-opus-v0.1.5) - 2026-12-05

### Other

- Check every fork's upstream, and fold the vendor syncs into one quest ([#140](https://github.com/moq-dev/kodecs/pull/140))

## [0.1.4](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.3...kodecs-opus-v0.1.4) - 2026-12-04

### Other

- bit-exact AVX2 kernels, and benchmark SIMD libopus ([#132](https://github.com/moq-dev/kodecs/pull/132))

## [0.1.3](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.2...kodecs-opus-v0.1.3) - 2026-12-04

### Other

- Switch kodecs-opus encoding to the safe libopus 1.6.1 port and delete c2rust ([#126](https://github.com/moq-dev/kodecs/pull/126))
- Port the libopus 1.6.1 CELT encoder to safe Rust ([#123](https://github.com/moq-dev/kodecs/pull/123))
- Port the libopus 1.6.1 SILK encoder to safe Rust ([#124](https://github.com/moq-dev/kodecs/pull/124))
- Switch kodecs-opus decoding to the safe libopus 1.6.1 port ([#116](https://github.com/moq-dev/kodecs/pull/116))

## [0.1.2](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.1...kodecs-opus-v0.1.2) - 2026-12-03

### Added

- *(opus)* port the libopus 1.6.1 SILK decoder to safe Rust

### Fixed

- *(opus)* refuse SILK DTX packets before updating concealment state
- *(opus)* refuse SILK DTX frames before decoding, and test partial concealment
- *(opus)* satisfy clippy, add a random-packet SILK check, and finish the quest

### Other

- Merge pull request #100 from moq-dev/quest/m1/opus-safe/decoder-silk
- Merge remote-tracking branch 'origin/main' into fix/merge-silk-decoder-port

## [0.1.1](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.0...kodecs-opus-v0.1.1) - 2026-12-03

### Added

- *(opus)* port libopus 1.6.1's CELT decoder and PLC to safe Rust
- *(opus)* stage the safe libopus 1.6.1 core
- *(kodecs-opus-harness)* compare the safe Opus candidates, with a decoder fuzz target, benches, and spikes
- *(kodecs-opus-harness)* check Opus implementations against C libopus, and round float2int as libopus does

### Fixed

- *(opus)* address CELT review notes
- *(opus)* preserve libopus ICDF remainder allocation
- *(kodecs-opus)* derive SILK LTP codebook pointers from the whole table
- *(kodecs-opus)* keep buffer provenance on CELT, hybrid, and stereo SILK decode
- *(kodecs-opus)* preserve decoder buffer provenance and valid SILK state
- *(kodecs-opus-harness)* score both vector references, own scratch dirs, and cover multi-frame packets

### Other

- *(opus)* carry libopus 1.6.1's copyright holders and drop opus-pure mention
- *(opus)* document staging lint allowances
- *(opus)* cover deterministic range-coded bits
- Use shared packet bytes in Opus differential tests
- Merge main and update the Opus bridge quest link
- Merge pull request #23 from moq-dev/quest/m1/audit-code
- Merge pull request #19 from moq-dev/quest/m1/opus-safe/harness
- Merge pull request #26 from moq-dev/quest/m1/audit-deps
- Merge remote-tracking branch 'origin/main' into quest/m1/audit-code
- Merge origin/main into quest/m1/opus-safe/harness
- clarify slice padding, CUDA storage, and prerequisites
- audit the published crate documentation
- audit dependencies and refresh workflow pins
- *(kodecs-opus)* drop lint suppressions the transpiled modules no longer need

## [0.1.0]

### Added

- Forked from `unsafe-libopus` 0.2.0. Developed in moq-dev/moq as `moq-opus`, then `kopus`, and first published as `kodecs-opus`.
- A safe API: `Encoder`, `Decoder` with its `Mapping`, `Error`, and the `packet` helpers.

### Changed

- The transpiled C API (`opus_*` functions, `*_ctl!` macros, `externs`, `varargs`) is private; callers use the safe API instead.

### Fixed

- SILK and hybrid packet loss concealment, and SILK DTX comfort noise, no longer saturate to full scale.
- No pointer subtraction across allocations: the 66 `offset_from` terms c2rust made of libopus's `OPUS_COPY`/`OPUS_MOVE` type check, undefined behavior when the buffers differ, are gone.
