# [S] Every fork has its upstream's fixes, and peers have been surveyed

## Goal

Each forked or ported crate carries every security and correctness fix its
upstream has landed since the last check, each ported with its test or recorded
as not applying, and each crate's `Upstream` record names the newest upstream
commit or release checked and the date. Ideas worth taking from peer
implementations are filed as quests or issues.

## Plan

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Move from `m1` to `m2` alongside the other recurring scheduled audits
  (rejected: keeping a February 2027 recurring quest in `m1`).

Recurs once per MoQ release cycle: recreate this quest in `m2` after each run
with a `Scheduled` date about two months out.

Each run, for every row below:

- Compare upstream's default branch with the commit or release recorded in the
  crate's `Upstream` record. Also check upstream's security advisories, the
  GitHub Advisory Database and RustSec for its crate names, because cargo-deny
  cannot see an advisory against a fork. Port an XS security or correctness fix
  with its regression test in the run's PR, or record why it does not apply.
  Plan anything larger with `/quest-plan`. Skip dependency bumps and new API
  that has no consumer.
- Skim the peers for features, fixes or designs the crate lacks, such as a
  bug class that peers guard against and we don't. File each one worth having
  as a quest with `/quest-plan`, or as an issue in this repository; post
  nothing on the peers' projects. Don't port during the survey. Study copyleft
  peers (FFmpeg, GStreamer, libcamera) through their behavior, docs and
  benchmarks, never their source.
- Update the record, keeping the dispositions short.

| Crate | Upstream | Record | Peers |
| --- | --- | --- | --- |
| kodecs-vaapi, kodecs-h265 | [chromeos/cros-libva](https://github.com/chromeos/cros-libva), [chromeos/cros-codecs](https://github.com/chromeos/cros-codecs), and the [discord/cros-libva](https://github.com/discord/cros-libva) and [discord/cros-codecs](https://github.com/discord/cros-codecs) baselines | `kodecs-vaapi/README.md` | FFmpeg's VA-API encoders, GStreamer's `va` plugin, Chromium's `media/gpu/vaapi` (AV1, pipelined encode over a surface pool) |
| kodecs-nvenc | [ViliamVadocz/nvidia-video-codec-sdk](https://github.com/ViliamVadocz/nvidia-video-codec-sdk), and NVIDIA's Video Codec SDK releases | `kodecs-nvenc/README.md` | FFmpeg's `nvenc` and `cuviddec`, the SDK's samples |
| kodecs-v4l | [raymanfx/libv4l-rs](https://github.com/raymanfx/libv4l-rs) | `kodecs-v4l/README.md` | ChromeOS's `v4l2r`, libcamera |
| kodecs-rtmp | [KallDrexx/rust-media-libs](https://github.com/KallDrexx/rust-media-libs) | `kodecs-rtmp/src/lib.rs` | FFmpeg's RTMP, Veovera's enhanced-RTMP spec |
| kodecs-srt | [rosalyntg/srt-rs](https://github.com/rosalyntg/srt-rs) | `kodecs-srt/src/lib.rs` | Haivision's libsrt |
| kodecs-alsa | [diwic/alsa-rs](https://github.com/diwic/alsa-rs) | `kodecs-alsa/README.md` | cpal's ALSA host |
| kodecs-pipewire | [pipewire-rs](https://gitlab.freedesktop.org/pipewire/pipewire-rs) | `kodecs-pipewire/README.md` | PipeWire's C examples, OBS's PipeWire capture |
| kodecs-opus | [xiph/opus](https://github.com/xiph/opus) releases | `kodecs-opus/README.md` | other Rust Opus implementations on crates.io |
| kodecs-h264 | none: written here | none | OpenH264 and edge264, and FFmpeg as a decoder benchmark only, per the [clean-room rule](/quest/m1/kodecs-h264/README.md) |

kodecs-opus is checked bit for bit against a libopus release, so it moves only
when libopus tags a release: plan the port of a new release's core changes with
`/quest-plan` (the neural features stay out). Don't port from upstream `main`.

Learned: most upstreams are dormant, so a run is usually a few API calls per
row. Deleting an unused API beats porting a fix to it, as kodecs-v4l's
`control` module showed. Discord's public forks carry nothing past the
baselines on their `discord-*` branches; their `main` mirrors ChromeOS.

## Scheduled

- 2027-02-01 - about one MoQ release cycle after the 2026-12-04 run
