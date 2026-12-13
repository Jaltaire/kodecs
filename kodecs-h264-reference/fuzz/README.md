# Fuzzing kodecs-h264 and kodecs-h265 against FFmpeg

Two targets compare kodecs with FFmpeg on the same bytes. The nightly Fuzz workflow runs both in
the `.#reference` shell, which binds libavcodec, and `just reference` replays their checked-in
inputs, as `just test` leaves this crate out.

- `differential` decodes the stream with kodecs-h264's decoder and with FFmpeg, and fails where
  both decode it, FFmpeg without error, and kodecs-h264's pictures differ, or where kodecs-h264
  panics. kodecs-h264 may refuse a stream FFmpeg decodes, as it errors on spec violations FFmpeg
  decodes past. Its body is `kodecs_h264_reference::fuzz::differential`, which
  `tests/differential.rs` runs over `../tests/data` (kodecs-h264's test streams, by symlink),
  which seeds it, and `regressions/differential/`.
- `h265_differential` parses the stream's parameter sets and slice segment headers with
  kodecs-h265 and with FFmpeg's HEVC parser, and fails where both accept a segment and derive
  different picture sizes, formats, profiles, levels, frame rates, slice types, or picture order
  counts, or where kodecs-h265 panics. kodecs-h265 may refuse units FFmpeg accepts. Its body is
  `kodecs_h264_reference::h265::differential`, whose module documents what it compares, and which
  `tests/h265_differential.rs` runs over `seeds/h265_differential` (kodecs-h265's test streams, by
  symlink), which seeds it, and `regressions/h265_differential/`.

```bash
just fuzz differential -- -max_total_time=300
just fuzz h265_differential -- -max_total_time=300
```

libFuzzer writes what it discovers to `corpus/<target>/`, which `.gitignore` keeps out of git. A
failing input, once fixed, goes in `regressions/<target>/`, which `just reference` replays.
