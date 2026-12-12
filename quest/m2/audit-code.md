# [L] Audit the code

## Goal

Audit the codebase for dead code, lint opt-outs, and unnecessary complexity, plan follow-up cleanups, and update the baseline for the next run.

## Plan

Baselines and exclusions from the 2026-11-30 run:

- Out of scope: bindgen output (`kodecs-nvenc/src/sys/linux_sys/`,
  `kodecs-v4l/src/sys/`). kodecs-opus's c2rust modules are gone: audit its safe
  1.6.1 port, which keeps libopus's operation order for bit-exactness. kodecs-h264's derived `parser.rs`, `write.rs`, and `bits.rs` are gone;
  audit the `syntax` module that replaced them.
- The first run removed crate-wide lint opt-outs. Check the current handwritten
  lint exceptions as well as the generated binding modules' exceptions by
  dropping them and re-linting.
- Check public items against moq-dev/moq's actual usage (`gh search code --repo
  moq-dev/moq kodecs_<crate>`). Check any open MoQ adoption PR for a crate whose
  switch has yet to land. MoQ usually formats kodecs errors with `{e:?}` and
  rarely matches variants.
- Kept on purpose: kodecs-nvenc's `ResourceApi`, `CompletionDriver`, and
  `same_session` test seams (each has fake-driver tests), and kodecs-rtmp's
  unverified handshake packet 2 (Flash players fail the check).

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate, which holds this audit behind multi-month decoder work).

### Test coverage

Carried over from the removed `tests` audit.

Measure line coverage once with cargo-llvm-cov from nixpkgs and nixpkgs' LLVM matching
`rustc -vV`'s (`LLVM_COV`, `LLVM_PROFDATA`), over `--workspace --all-targets --all-features`
with a scratch `CARGO_TARGET_DIR`; commit no tooling.

Baseline (2026-11-30, without a GPU or vivid), lines covered:

- kodecs-rtmp 93.4% (5,521 lines)
- kodecs-h264 70.2% (2,553), mostly the cros-codecs-derived parser and writer that
  https://github.com/moq-dev/kodecs/pull/90 since deleted
- kodecs-nvenc 44.2% (7,915): the driver calls need an NVIDIA GPU, so their tests are ignored
- kodecs-opus 28.1% (27,883): c2rust baseline before [moq-dev/kodecs#126](https://github.com/moq-dev/kodecs/pull/126) replaced it with the safe libopus 1.6.1 port; [`kodecs-opus-harness`](/kodecs-opus-harness) diffs it against C libopus
- kodecs-v4l 17.2% (1,407): streaming needs vivid, which the Nightly's `just v4l2` loads

Review the Opus differential harness, vivid mmap restart and timeout recovery,
H.264 conformance and differential fuzzing, and Nightly benchmarks. Check
whether CI now runs Miri for Opus or exercises the ignored hardware tests on a
GPU host. The V4L2 trim removed userptr streaming and its tests
([moq-dev/kodecs#60](https://github.com/moq-dev/kodecs/pull/60)).

## Role

- advice

## Scheduled

- 2026-12-07 - one week after the last run
