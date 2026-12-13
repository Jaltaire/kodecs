# [XS] Run just nvidia on WSL2

## Goal

`just nvidia` runs the ignored `kodecs-nvenc` tests on a WSL2 host with an
NVIDIA GPU, where it now exits on a missing driver library.

## Plan

- WSL2 exposes the GPU through `/dev/dxg` and ships its driver libraries in
  `/usr/lib/wsl/lib`, which the recipe never searches: it picks
  `/run/opengl-driver/lib` on NixOS and `/usr/lib/x86_64-linux-gnu`
  otherwise. Select `/usr/lib/wsl/lib` when `/dev/dxg` exists.
- WSL's driver ships no `libnvidia-ptxjitcompiler.so.1`, so link that library
  only where the host has it, and keep failing loudly on the other three.
- Found by [moq-dev/kodecs#257](https://github.com/moq-dev/kodecs/pull/257):
  `LD_LIBRARY_PATH=/usr/lib/wsl/lib cargo test -p kodecs-nvenc -- --ignored`
  passes all four GPU tests there.

## Hosts

- linux - needs a WSL2 host with an NVIDIA GPU to verify
