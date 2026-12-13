# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-v4l-v0.3.0...kodecs-v4l-v0.3.1) - 2026-12-13

### Fixed

- *(kodecs-v4l)* call libc::ioctl, close on exec, and validate driver indices and offsets ([#259](https://github.com/moq-dev/kodecs/pull/259))

### Other

- *(kodecs-v4l)* document the public API and raw-call safety ([#264](https://github.com/moq-dev/kodecs/pull/264))

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-v4l-v0.2.2...kodecs-v4l-v0.3.0) - 2026-12-07

### Other

- [**breaking**] move state machines to typestate and deduplicate shared patterns ([#199](https://github.com/moq-dev/kodecs/pull/199))

### Changed

- **Breaking:** `io::mmap::Stream` is `Stream<S>`: `with_buffers` returns a `Stopped` stream,
  `start` returns a `Streaming` one that reads frames with `next_frame` and runs
  `VIDIOC_STREAMOFF` on drop, and `next` no longer starts the stream on first use. See
  [MIGRATE.md](MIGRATE.md).

### Removed

- **Breaking:** the `io::traits` module with its `Stream` and `CaptureStream` traits.

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-v4l-v0.2.1...kodecs-v4l-v0.2.2) - 2026-12-05

### Other

- Trim single-use helpers, restating docs, and redundant tests from kodecs-pipewire and kodecs-v4l ([#155](https://github.com/moq-dev/kodecs/pull/155))

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-v4l-v0.2.0...kodecs-v4l-v0.2.1) - 2026-12-05

### Other

- Check every fork's upstream, and fold the vendor syncs into one quest ([#140](https://github.com/moq-dev/kodecs/pull/140))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-v4l-v0.1.0...kodecs-v4l-v0.2.0) - 2026-12-03

### Added

- *(v4l)* [**breaking**] trim streaming to mmap capture

### Fixed

- *(kodecs-v4l)* Node::name returns None for a node it can't number
- *(kodecs-v4l)* [**breaking**] never panic on driver input, and keep a start failure's cause

### Other

- Merge pull request #33 from moq-dev/quest/m1/windows
- plan native Windows support
- Merge remote-tracking branch 'origin/main' into quest/m1/audit-code
- Merge pull request #21 from moq-dev/quest/m1/v4l-hardening
- Merge pull request #27 from moq-dev/quest/m1/audit-docs
- *(kodecs-v4l)* name every break since moq-v4l 0.1.0 ([#29](https://github.com/moq-dev/kodecs/pull/29))
- audit the published crate documentation
- *(kodecs-v4l)* inline the syscall wrappers, derive FourCC equality, and fix stale docs

## [0.1.0]

First release as `kodecs-v4l`, continuing `moq-v4l` 0.1.0 from moq-dev/moq; the
`moq-v4l` entries below are that crate's releases. See `MIGRATE.md`.

### Changed

- **Breaking:** Renamed from `moq-v4l` and moved to [moq-dev/kodecs](https://github.com/moq-dev/kodecs). Depend on `kodecs-v4l` and write `kodecs_v4l::` for `moq_v4l::`.
- **Breaking:** `v4l2::open` returns an `OwnedFd` that closes the device when dropped, and `v4l2::close` is removed: it closed any fd from safe code.
- **Breaking:** `io::mmap::Stream` has no lifetime parameter; write `Stream` for `Stream<'static>`.
- **Breaking:** The unused control API (`control`, `Control`, `Device::{query_controls, control, set_control, set_controls}`) and the empty `v4l2::videodev` module are removed ([moq-dev/moq#7459](https://github.com/moq-dev/moq/pull/7459)), and `buffer::Type::VbiCaputre` is spelled `VbiCapture`.

### Fixed

- Dropping a stream, its buffers, or a device handle never panics, whatever error tearing down returns. A userptr stream the driver cannot release leaks its buffers rather than freeing memory the driver may still write.
- `OutputStream::next` on the mmap stream fills every buffer once before it waits, waits on the dequeue instead of before the first queue, and can be called again after it fails without queueing a buffer twice. It used to time out on every frame.
- `set_timeout` saturates at `i32::MAX` milliseconds instead of panicking, `Handle::poll` restarts an infinite wait after `EINTR` and ends a finite one early as a timeout, `v4l2::open` returns `InvalidInput` for a path with a NUL byte instead of panicking, and `with_buffers` fails when the driver grants no buffers.

- `CaptureStream::next` on the mmap and userptr streams can be called again after it returns `ErrorKind::TimedOut`, including on the first read after a restart. It used to queue a buffer the driver already held, which failed with EINVAL.

## moq-v4l 0.1.0

A version-only bump of 0.0.1 ([moq-dev/moq#4033](https://github.com/moq-dev/moq/pull/4033)).

## moq-v4l [0.0.1](https://github.com/moq-dev/moq/releases/tag/moq-v4l-v0.0.1) - 2026-09-23

### Added

- *(video)* fork v4l in-tree with checked-in V4L2 bindings ([#3867](https://github.com/moq-dev/moq/pull/3867))
