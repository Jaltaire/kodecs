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

Decided 2026-12-13 (maintainer, /quest-run): ✅ return the pending pictures with the error (rejected: cap the queue at the DPB size plus one, dropping the oldest; drop pending pictures on failure), because the bound then follows from the DPB size by design; it breaks the API.

- Make `decode`'s error and `DecodeExportedError::Decode` carry the pictures
  that came due, so a failed access unit never leaves them queued, and record
  the break in `kodecs-vaapi/MIGRATE.md`. Export failures keep retaining
  pictures for the download fallback, as documented.
- Make the fuzz body (`kodecs-vaapi/src/fuzz.rs`) check the
  live-surface bound after every call, not only successful ones, and commit
  the repro as a regression input under
  `kodecs-vaapi/fuzz/regressions/vaapi_h265/`.
