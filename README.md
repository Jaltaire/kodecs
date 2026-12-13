# kodecs

Media crates for Rust that work independently of [MoQ](https://github.com/moq-dev/moq). The libraries below are versioned separately. The table describes the workspace, which may be ahead of crates.io.

| Crate | Purpose | Releases |
| --- | --- | --- |
| [`kodecs-alsa`](kodecs-alsa) | ALSA PCM streaming and device enumeration, loaded at runtime on Linux | [crates.io](https://crates.io/crates/kodecs-alsa) |
| [`kodecs-h264`](kodecs-h264) | H.264 bitstream parsing and writing, software decoding through High profile, and Constrained Baseline encoding | [crates.io](https://crates.io/crates/kodecs-h264) |
| [`kodecs-h265`](kodecs-h265) | H.265 bitstream parsing | [crates.io](https://crates.io/crates/kodecs-h265) |
| [`kodecs-mpegts`](kodecs-mpegts) | Sans-io MPEG transport stream parsing, packetization, scheduling and clock recovery | Pending first release |
| [`kodecs-nvenc`](kodecs-nvenc) | NVENC and NVDEC, loaded from the NVIDIA driver at runtime on Linux | [crates.io](https://crates.io/crates/kodecs-nvenc) |
| [`kodecs-opus`](kodecs-opus) | Opus decoding and encoding in safe Rust from libopus 1.6.1 | [crates.io](https://crates.io/crates/kodecs-opus) |
| [`kodecs-pipewire`](kodecs-pipewire) | PipeWire streaming, registry, and SPA types, loaded at runtime on Linux | Pending first release |
| [`kodecs-rtmp`](kodecs-rtmp) | RTMP handshake, chunk codec, AMF0, and session state machines | [crates.io](https://crates.io/crates/kodecs-rtmp) |
| [`kodecs-srt`](kodecs-srt) | Sans-io SRT in live mode: handshakes, retransmission, TSBPD, and statistics | [crates.io](https://crates.io/crates/kodecs-srt) |
| [`kodecs-v4l`](kodecs-v4l) | Video4Linux 2 bindings | [crates.io](https://crates.io/crates/kodecs-v4l) |
| [`kodecs-vaapi`](kodecs-vaapi) | VA-API hardware encoding and decoding on Linux | [crates.io](https://crates.io/crates/kodecs-vaapi) |

## Development

Three workspace members are for testing and benchmarking only. [`kodecs-h264-harness`](kodecs-h264-harness) checks H.264 conformance and encoder reconstructions, and benchmarks kodecs-h264's decoder kernels.
[`kodecs-h264-reference`](kodecs-h264-reference) supplies OpenH264, FFmpeg and x264 for comparisons.
[`kodecs-opus-harness`](kodecs-opus-harness) checks the Rust port against C libopus.

Run inside the Nix dev shell so local tooling matches the merge queue:

```bash
nix develop --command just check  # lint, format, and compile checks (outside Windows, just test lints the test targets)
nix develop --command just test   # tests, and lints of test, bench, and example targets
nix develop --command just verify # Verus proofs, Linux only
nix develop --command just ci     # all of the above: what the merge queue runs, skipping checks whose inputs are unchanged (quest.toml)
nix develop --command just fix    # fix what the checks can
nix develop --command just reference  # OpenH264 and FFmpeg (kodecs-h264-reference), which just ci only compiles, on Linux
nix develop --command just nvidia # kodecs-nvenc's NVENC and NVDEC tests on Linux
nix develop --command just v4l2   # kodecs-v4l's tests against the vivid virtual camera
nix develop --command just vaapi  # kodecs-vaapi's tests on each Intel and AMD GPU
nix develop --command just miri   # the FFI crates' offline tests under Miri, on Linux
nix develop --command just sanitize  # the FFI crates' live tests under ASan and LSan
nix develop --command just semver # every released crate against crates.io
nix develop --command just interop  # kodecs-rtmp and kodecs-srt against FFmpeg and libsrt's srt-live-transmit over loopback
```

`just v4l2` and `just sanitize` need Linux with the `vivid` module loaded (`sudo modprobe vivid`) and read-write access to its `/dev/video*` nodes; without them the V4L2 tests fail.

`just vaapi` needs Linux with an Intel or AMD render node under `/dev/dri`, and brings its own libva, drivers, and FFmpeg from nixpkgs; without a node the tests fail.

On Windows, run `just ci` from Git Bash with the MSVC Rust toolchain plus `quest`, `just`, `cargo-shear`, and `cargo-sort` on PATH, at the versions the [Nightly workflow](.github/workflows/nightly.yml)'s `windows` job pins. It skips Verus and the reference crate. For `just fuzz`, also run `rustup toolchain install nightly` and `cargo install --locked cargo-fuzz`, and install Visual Studio's C++ AddressSanitizer component.

The repository's shared files are available under either [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT). See each crate's `Cargo.toml` for its license and the crate directory for any additional notices.
