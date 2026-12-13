# [M] Audit the docs

## Goal

Audit repository documentation, crate lists, and downstream adoption claims against the code, plan follow-up fixes, and update the baseline for the next run.

## Plan

The [2026-12-13 audit](https://github.com/moq-dev/kodecs/pull/289) checked
[af9dcdd](https://github.com/moq-dev/kodecs/commit/af9dcdd06533e2cba3082649d46ea9652825a5f2).

- Nine libraries were on crates.io. MPEG-TS and PipeWire awaited first publication.
  Both H.264 test crates and the Opus harness set `publish = false`.
- [MoQ's workspace](https://github.com/moq-dev/moq/blob/faef780af6135209e22dd928a7c66a0dda17139b/Cargo.toml)
  used eight directly. Audio used Opus, video used H.264, H.265, NVENC, V4L2
  and VA-API, the muxer used both video parsers, and the bridges used RTMP and SRT.
- After the fixes, rustdoc reported 824 missing docs on handwritten APIs
  (ALSA 126, PipeWire 452, SRT 246), down from 878. Count separately the 29
  hand-transcribed NVENC version constants in `sys/version.rs` and the 6,766
  bindgen warnings (NVENC 2,503, PipeWire 1,365, V4L2 2,886, VA-API 12).

Check the root crate list against the workspace manifest and crates.io API.
Verify downstream adoption claims against the downstream manifests or published
dependency metadata. Check HTTP links with GET (`Accept: text/html` for crates.io
pages) and verify fragments where a guide has moved. Check the rendered rustdoc
field links too. For a missing first-release tag, the published crate records
the source commit in `.cargo_vcs_info.json`.

Use the existing `just check` and `just test` for rustdoc and doctests. Inventory
all members on Linux in the `.#reference-build` shell after fetching build inputs.

```sh
RUSTDOCFLAGS="--force-warn missing_docs" cargo doc --workspace --no-deps --all-features --locked --message-format=json
```

Group `missing_docs` diagnostics by target and primary source file. Count
macro expansions in handwritten wrappers with the wrapper, and only the
generated files themselves as bindgen output.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate).

## Role

- advice

## Scheduled

- 2026-12-20 - one week after the last run
