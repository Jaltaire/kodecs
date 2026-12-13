kodecs is a Cargo workspace of media crates that are useful without MoQ; moq-dev/moq depends on them by crates.io version. See `README.md` for the crates.

# Commands

Run recipes inside the Nix dev shell so local tooling matches the merge queue. `nix develop --command just ci` is the queue's whole gate (lint, format, compile, tests, and Verus proofs, which skip off Linux): run it before pushing. `just --list` names the other recipes.

On Windows, which has no Nix, run `just` from Git Bash with the tools the Nightly `windows` job pins on PATH. The merge queue gates on Linux only, so a Windows `just ci` pass does not replace the Linux one.

# Rules

- No crate here depends on a MoQ crate or MoQ concept; code that needs one stays in moq-dev/moq. A crate moq-dev/moq publishes that is itself useful without MoQ, such as `kio`, doesn't count.
- A change spanning both repositories lands here first. Develop it in moq-dev/moq with a `[patch.crates-io]` override that never lands, then bump the published version there.
- GPU tests are `#[ignore = "requires ..."]` until a GPU host joins the merge queue. Run them with `--ignored` (`just nvidia` for NVIDIA and `just vaapi` for Intel and AMD, on Linux) and make them fail when hardware is unavailable. V4L2 tests need only the kernel's `vivid` module, which no merge queue runner loads, so they stay ignored and the hosted Nightly runs them (`just v4l2`). The `kodecs-rtmp` and `kodecs-srt` interop tests spawn FFmpeg and libsrt's `srt-live-transmit` over loopback, so they stay ignored too and Nightly runs them (`just interop`).

# Upstreams & Downstreams

- **Upstreams**: `kixel-ai/rind`, `kixel-ai/swole`, and `kixel-ai/quest`.
- **Downstreams**: `moq-dev/moq` (crates.io) and `kixel-ai/kixel.ai` (private).

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
