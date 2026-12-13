# [XS] Remove six SRT errors the driver cannot receive

## Goal

At the next breaking release, trim the errors a caller of `kodecs-srt` has to
handle to the cases the library can return. Keep packet parsing, handshake
rejections and option validation unchanged.

## Plan

The [code audit](https://github.com/moq-dev/kodecs/pull/302) found six variants
left over from the socket-based implementation. Removing them in a scratch
build passed all-target, all-feature Clippy and the SRT tests.

- Drop `LocalPortRequiredToListen`, `MismatchedAddressFamilies`,
  `InvalidRemoteAddress` and `InvalidLocalAddress` from `OptionsError`.
  The driver owns the socket addresses. `SocketOptions` takes neither one.
  Drop `InvalidStreamId` too. `StreamId` parsing returns `StreamIdError` directly.
- Drop `PacketParseError::BadFilter`. Handshake extension 7 goes through
  `Unsupported::Filter` to `CoreRejectReason::Filter`. A standalone filter
  gets `UnsupportedSrtExtensionType`. Preserve both outcomes.
- Document the removed match arms in `kodecs-srt/MIGRATE.md`. The
  [MoQ driver](https://github.com/moq-dev/moq/blob/9c1e46abb11c8c1ac6c40163d1cebd7c65a318ed/rs/moq-srt/src/srt.rs)
  wraps option errors in `io::Error` and names none of the six. Recheck
  downstream matches when making the change.

## Waiting

- Maintainer: Remove these six public variants with the next breaking release of kodecs-srt? Downstream code can still name or construct them.
  - Remove them together (Recommended) - exhaustive matches on OptionsError stop requiring impossible cases, with migration in the same release as other breaking changes
  - Keep them - preserve source compatibility for callers that name the variants
