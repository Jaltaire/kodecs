# [S] Bound kodecs-vaapi's ready queue across failing decode calls

## Goal

A hostile stream whose access units all fail to decode can no longer make
`kodecs-vaapi`'s `Decoder` hold a GPU surface per call. Today `decode` and
`decode_exported` leave the pictures that came due queued when they fail
(`DecodeExportedError::Decode`), so the ready queue grows by one surface for
each failing call until a call succeeds.

Repro, found by the `vaapi_h265` fuzz target in
[moq-dev/kodecs#286](https://github.com/moq-dev/kodecs/pull/286): feed the
H.265 decoder the first access unit of `main_64x64_bframes_10f.h265` 40 times,
each followed by an end-of-sequence unit `00 00 01 4a 01` and a bad slice
`00 00 01 02 01 ff ff ff`. Afterwards 40 surfaces are live, and the next
successful call returns all 40 pictures.

## Plan

- Once settled, make the fuzz body (`kodecs-vaapi/src/fuzz.rs`) check the
  live-surface bound after every call, not only successful ones, and commit
  the repro as a regression input under
  `kodecs-vaapi/fuzz/regressions/vaapi_h265/`.

## Waiting

- Maintainer: How should kodecs-vaapi's `Decoder` bound the pictures that come due during a decode call that then fails? Today they stay queued for the next call, which lets a stream of failing access units hold a GPU surface each without limit.
  - Return them with the error (Recommended) - `DecodeExportedError::Decode` (and `decode`'s error) carries the pictures that came due, so the queue never outlives a call and the bound follows from the DPB size by design; a breaking API change.
  - Cap the queue at the DPB size plus one - drop the oldest picture with a warning; no API change, but silently loses pictures and changes the documented contract.
  - Drop them on failure - the simplest bound, but loses pictures that decoded fine before the failing unit.
