# [M] Add Nightly Miri, ASan/LSan, bindgen layout tests, and semver checks

## Goal

Catch unsafe-code UB, C-side memory leaks/UAFs, ABI layout drift, and
accidental semver breaks automatically in Nightly without adding toolchain or
wall-time cost to the merge queue (`just ci`).

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Keep `just ci` fast and put Miri, ASan/LSan, and `cargo-semver-checks` in
  Nightly (rejected: gating `cargo-semver-checks` or Miri in `just ci`).

Implementation:

- **Nightly Miri job** (`.github/workflows/nightly.yml` + `just miri` recipe):
  run `cargo +nightly miri test` over the unsafe/mocked pure-Rust layers:
  - `kodecs-pipewire` (`spa/pod/{serialize,deserialize,frame}`, `teardown`,
    `listener`)
  - `kodecs-vaapi` (`buffer/proc_pipeline`, `codec/{h264,h265}`, offline
    mocked `VaApi` tests)
  - `kodecs-nvenc` (offline mocked `safe/{api,buffer,session}` tests)
  - `kodecs-alsa` (`pcm::timestamp` union/sentinel tests)
- **Nightly ASan + LSan job** (`.github/workflows/nightly.yml`): run live C-FFI
  tests under AddressSanitizer + LeakSanitizer against the private headless
  `pipewire` daemon (`kodecs-pipewire`), `vivid` (`kodecs-v4l`), and `null`
  ALSA PCM (`kodecs-alsa`), catching C-heap leaks and callback UAFs.
- **Restore bindgen ABI layout tests**: drop `--no-layout-tests` from
  `kodecs-alsa/bindgen.sh`, `kodecs-pipewire/bindgen.sh`, and
  `kodecs-v4l/src/sys/bindgen.sh`, gating generated layout tests under
  `#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]` (and note
  that `kodecs-nvenc/src/sys/linux_sys/` currently gates its layout tests on
  `#[cfg(target_os = "linux")]`). For `kodecs-vaapi/bindgen.sh`, keep the
  x86_64 vs i686 dual-arch parity diff clean by generating layout tests from
  the wide (x86_64) pass only and appending them behind the x86_64 Linux test
  gate after the merge check. Update `kodecs-vaapi/README.md`,
  `kodecs-v4l/README.md`, and `kodecs-v4l/src/sys/mod.rs` to reflect the
  Linux x86_64 layout-test gate.
- **Wire `cargo-semver-checks` in Nightly**: `flake.nix` already installs
  `cargo-semver-checks`, but nothing runs it. Add a Nightly step (and `just`
  recipe) checking every published crate against its last crates.io release so
  unintended breaking changes surface before release.

## Hosts

- linux - Linux FFI ASan/LSan and x86_64 Linux bindgen layout tests require Linux

## Required

- [PipeWire channel and soundness](/quest/m1/kodecs-pipewire-channel-and-soundness.md) - fixes PipeWire soundness before running Miri/ASan
- [VA-API soundness and mock](/quest/m1/kodecs-vaapi-soundness-and-mock.md) - fixes `proc_pipeline` Stacked Borrows UB and adds the offline `VaApi` mock for Miri
- [NVENC soundness](/quest/m1/kodecs-nvenc-soundness.md) - fixes NVENC soundness before Miri
