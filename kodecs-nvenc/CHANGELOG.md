# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.4.1](https://github.com/moq-dev/kodecs/compare/kodecs-nvenc-v0.4.0...kodecs-nvenc-v0.4.1) - 2026-12-13

### Other

- Enable clippy::allow_attributes workspace-wide ([#204](https://github.com/moq-dev/kodecs/pull/204))

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-nvenc-v0.3.0...kodecs-nvenc-v0.4.0) - 2026-12-07

### Other

- [**breaking**] move state machines to typestate and deduplicate shared patterns ([#199](https://github.com/moq-dev/kodecs/pull/199))

### Changed

- **Breaking:** `Session` is `Session<S>`, `Active` by default. `Session::end_of_stream` consumes
  the session and returns `Session<Ended>`, or the error with the active session, so encoding
  after end of stream no longer compiles. See [MIGRATE.md](MIGRATE.md).

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-nvenc-v0.2.0...kodecs-nvenc-v0.3.0) - 2026-12-05

### Fixed

- *(kodecs-nvenc)* [**breaking**] register external surfaces at their allocation height ([#152](https://github.com/moq-dev/kodecs/pull/152))

### Other

- Check every fork's upstream, and fold the vendor syncs into one quest ([#140](https://github.com/moq-dev/kodecs/pull/140))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-nvenc-v0.1.0...kodecs-nvenc-v0.2.0) - 2026-12-03

### Fixed

- *(kodecs-nvenc)* [**breaking**] read NVIDIA driver status codes as integers
- *(kodecs-h264)* convert frame_crop at build, in the crop unit the bitstream signals

### Other

- *(kodecs-nvenc)* [**breaking**] trim the wrapper and return encoded picture types
- Merge remote-tracking branch 'origin/main' into quest/m1/audit-code
- clarify slice padding, CUDA storage, and prerequisites
- audit the published crate documentation
- *(kodecs-nvenc)* lint the hand-written wrapper, and drop the unused driver entries

## [0.1.0]

First release as `kodecs-nvenc`, continuing `moq-nvenc` 0.1.2 from moq-dev/moq; the
`moq-nvenc` entries below are that crate's releases. See `MIGRATE.md`.

### Changed

- `Buffer`, `Bitstream`, and `RegisteredResource` are no longer `Send`: they share their session's driver handle, which is not thread-safe. Create the session on the thread that uses it.
- `Session::register_cuda_resource` is `unsafe`. The caller verifies that `pitch` is the row stride in bytes and that the buffer covers all planes of the session's format.
- `Session::encode_picture` and `Session::end_of_stream` take `&mut self`. `encode_picture` returns `Rejected`, which hands back both buffers (for example to retry after `ErrorKind::EncoderBusy`). Both refuse once end-of-stream is accepted, with `ErrorKind::InvalidCall`.
- `Session::register_generic_resource` and `Session::register_cuda_resource` only register the allocation; call `RegisteredResource::map` for each encode and pass the returned `MappedResource` to `Session::encode_picture`. Registration is the expensive call, so a reused input registers once.
- `RegisteredResource::map` refuses with `ErrorKind::InvalidCall` once an earlier mapping never unmapped (it failed to unmap, or its submission was abandoned or forgotten), and such a registration never releases its allocation.

### Fixed

- `Bitstream::lock` no longer builds a slice from a null address (an empty output reads as empty; a non-empty one at null is `ErrorKind::InvalidPtr`), and an error with no driver message no longer dereferences a null string.

## moq-nvenc [0.1.2](https://github.com/moq-dev/moq/compare/moq-nvenc-v0.1.1...moq-nvenc-v0.1.2) - 2026-09-26

### Fixed

- *(nvenc)* commit rate changes and cleanup only once the driver accepts ([#4146](https://github.com/moq-dev/moq/pull/4146))

## moq-nvenc [0.1.1](https://github.com/moq-dev/moq/compare/moq-nvenc-v0.1.0...moq-nvenc-v0.1.1) - 2026-09-25

### Fixed

- *(nvenc)* release the session after a failed submission ([#4139](https://github.com/moq-dev/moq/pull/4139))

## moq-nvenc [0.0.6](https://github.com/moq-dev/moq/compare/moq-nvenc-v0.0.5...moq-nvenc-v0.0.6) - 2026-09-23

### Added

- [**breaking**] refuse released spellings and drop unused deprecated APIs ([#3719](https://github.com/moq-dev/moq/pull/3719))

### Fixed

- *(nvenc)* [**breaking**] make driver loading fallible ([#3838](https://github.com/moq-dev/moq/pull/3838))
- *(moq-nvenc)* roll back failed resource mapping ([#3834](https://github.com/moq-dev/moq/pull/3834))
- *(nvenc)* [**breaking**] retain resources through completion ([#3835](https://github.com/moq-dev/moq/pull/3835))

### Other

- *(quest)* complete the media release review ([#3878](https://github.com/moq-dev/moq/pull/3878))

### Changed

- [**breaking**] `Encoder::load` validates the driver table and returns a non-exhaustive
  `LoadError`, as does `Encoder::initialize_with_cuda`; the public `ENCODE_API` and `EncodeAPI`
  are removed and loading never panics.
- [**breaking**] Buffers and registrations own the encoder lifetime, `Session::encode_picture`
  consumes its buffers and returns a `Submission` that holds them through completion, and raw
  registration and configuration entry points are `unsafe`. `EncoderOutput` and the raw picture
  parameters are removed.
- Failed resource mapping unregisters the registration before releasing its owner;
  `EncodeError::cleanup` exposes a rollback failure beside the primary error.

## moq-nvenc [0.0.5](https://github.com/moq-dev/moq/compare/moq-nvenc-v0.0.4...moq-nvenc-v0.0.5) - 2026-09-13

### Fixed

- *(moq-video)* cap NVENC keyframes with a single-frame VBV ([#3609](https://github.com/moq-dev/moq/pull/3609))

## moq-nvenc [0.0.4](https://github.com/moq-dev/moq/compare/moq-nvenc-v0.0.3...moq-nvenc-v0.0.4) - 2026-09-01

### Other

- *(rs)* point shared dependencies at [workspace.dependencies] ([#3098](https://github.com/moq-dev/moq/pull/3098))

## moq-nvenc [0.0.3](https://github.com/moq-dev/moq/compare/moq-nvenc-v0.0.2...moq-nvenc-v0.0.3) - 2026-07-25

### Other

- *(deps)* bump the cargo group across 1 directory with 2 updates ([#2455](https://github.com/moq-dev/moq/pull/2455))

## moq-nvenc [0.0.2](https://github.com/moq-dev/moq/compare/moq-nvenc-v0.0.1...moq-nvenc-v0.0.2) - 2026-07-23

### Other

- *(rust)* pin the toolchain and correct the MSRV claims ([#2462](https://github.com/moq-dev/moq/pull/2462))
