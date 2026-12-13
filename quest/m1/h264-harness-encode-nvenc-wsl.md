# [XS] Run the H.264 harness's NVENC clips encode on WSL2

## Goal

`kodecs-h264-harness/clips/encode.sh nvenc` encodes on a WSL2 host with an NVIDIA GPU, as `just nvidia` now does, rather than exiting on a missing driver library.

## Plan

- `encode.sh` copies `just nvidia`'s old driver-directory choice: on WSL2 it looks in `/usr/lib/x86_64-linux-gnu`, requires `libnvidia-ptxjitcompiler.so.1` that WSL's driver does not ship, and never links `libdxcore.so`. On NixOS-WSL it links nothing, so Nix's FFmpeg cannot load `libcuda`.
- Select `/usr/lib/wsl/lib` when `/dev/dxg` exists, link `libdxcore.so` there, and require the PTX JIT library only elsewhere, as the `nvidia` recipe does. Share the logic rather than copying it a second time where the two can reach one script.
- Found by review of [moq-dev/kodecs#272](https://github.com/moq-dev/kodecs/pull/272).

## Hosts

- linux - needs a WSL2 host with an NVIDIA GPU to verify
