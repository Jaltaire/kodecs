# [L] Audit the code

## Goal

Audit the codebase for dead code, lint opt-outs, and unnecessary complexity, plan follow-up cleanups, and update the baseline for the next run.

## Plan

The [2026-12-13 audit](https://github.com/moq-dev/kodecs/pull/302) checked
[all 14 workspace members](https://github.com/moq-dev/kodecs/commit/0688ce62ce10ca0c130eb192e1e0f6264b15ac90).

- In a scratch tree, drop `allow` and `expect` attributes, including those in
  macros and `cfg_attr`. Run workspace Clippy with all targets and features in
  `.#reference-build`, adding `--cap-lints warn -W unreachable-pub -W unnameable-types`.
  Check rustdoc too. This run used `--force-warn` for PipeWire to leave its
  sources untouched. The base had 212 `expect` and nine `allow` attributes.
  Seven of the nine covered bindings. The others covered ALSA's enum conversion (only
  four of five enums read back from C) and VA-API's Linux-only doc links on
  other targets. Leave bindgen output itself out of cleanup.
- Six handwritten `dead_code` warnings surfaced on Linux. This audit restricted
  H.264's `MAX_DIM` to Verus and `filter_line` to tests, and used the kernel
  set directly for dispatch. Recheck the three remaining cases against their
  users. ALSA generates `AudioTstampType::from_c_int`, the SRT listener tests
  read the reason for `NotHandled`, and the VA-API display owns the DRM file
  until it terminates.
- Trace public items through re-exports, `#[from]` conversions, features and
  [MoQ callers](https://github.com/moq-dev/moq/tree/9c1e46abb11c8c1ac6c40163d1cebd7c65a318ed/rs).
  Check open adoption PRs too. MoQ used eight crates directly. In particular
  it matched Opus and VA-API errors, and its driver used SRT's `as_elapsed`.
  ALSA, PipeWire and MPEG-TS adoption was still planned.
- Keep the safe Opus port's libopus 1.6.1 operation order for bit-exactness.
  Check H.264's `syntax` alongside its encoder and decoder. Keep NVENC's
  `ResourceApi` and `CompletionDriver` test seams and the `same_session`
  ownership check. The mock now verifies that foreign buffers never reach
  the driver. RTMP deliberately skips packet 2 verification for Flash compatibility.
- MPEG-TS had 89 lint exceptions, 24 in `schedule.rs` alone. Recheck the
  bounds on arithmetic and indexing as the [MPEG-TS consolidation](/quest/m2/kodecs-mpegts/consolidate.md)
  unifies the padded and unpadded scheduling paths.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate, which holds this audit behind multi-month decoder work).

### Test coverage

Fetch the inputs with `just fetch` and measure once on Linux in `.#reference`
so the reference tests can load OpenH264. Use a scratch `CARGO_TARGET_DIR`,
nixpkgs' cargo-llvm-cov and `LLVM_COV` and `LLVM_PROFDATA` matching
`rustc -vV` (0.9.1 and LLVM 22.1.8 this run). Commit no tooling.

```sh
cargo llvm-cov --workspace --all-targets --all-features --locked --lcov --output-path coverage.lcov
```

On the December 13 base, 994 tests passed and 60 were ignored (GPU, vivid,
RTMP and SRT interop). Count each LCOV `DA` line once per repository-relative
path and line number, covered if any count is positive. Strip prefixes before
the crate directory. LLVM reported 13 files under multiple paths, so summing
file totals double-counts lines. Include tests, examples and generated bindings
in the report. VA-API's generated `libva.rs` alone had 5,175 uncovered lines.

| Crate | Lines covered / total | Coverage |
| --- | ---: | ---: |
| kodecs-alsa | 1,101 / 2,069 | 53.2% |
| kodecs-h264 | 9,935 / 10,256 | 96.9% |
| kodecs-h264-harness | 1,397 / 1,526 | 91.5% |
| kodecs-h264-reference | 1,209 / 1,488 | 81.2% |
| kodecs-h265 | 2,316 / 2,633 | 88.0% |
| kodecs-mpegts | 7,938 / 8,923 | 89.0% |
| kodecs-nvenc | 4,296 / 8,160 | 52.6% |
| kodecs-opus | 14,163 / 14,600 | 97.0% |
| kodecs-opus-harness | 1,915 / 2,188 | 87.5% |
| kodecs-pipewire | 4,014 / 5,096 | 78.8% |
| kodecs-rtmp | 7,066 / 7,852 | 90.0% |
| kodecs-srt | 11,078 / 12,501 | 88.6% |
| kodecs-v4l | 331 / 868 | 38.1% |
| kodecs-vaapi | 5,515 / 14,206 | 38.8% |
| Workspace | 72,274 / 92,366 | 78.2% |

Recheck the [invariants audit](/quest/m2/audit-invariants.md) for the Opus
oracles, H.264 conformance and differential fuzzing, and the hardware suites.
At this baseline, Nightly ran vivid mmap restart and timeout recovery, with
[both passing](https://github.com/moq-dev/kodecs/actions/runs/49099172648/job/151033100574)
on identical V4L2 sources. It ran Miri on four FFI crates, excluding Opus.
No GPU job ran the ignored NVENC or VA-API tests. The
[benchmark job](https://github.com/moq-dev/kodecs/actions/runs/49099172648/job/151033100326)
was cancelled. Check [the existing benchmark work](https://github.com/moq-dev/kodecs/pull/177)
before filing a follow-up.

## Role

- advice

## Scheduled

- 2026-12-20 - one week after the last run
