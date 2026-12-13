#!/bin/sh
# Regenerates videodev2.rs from Linux 6.12 UAPI headers, given their include
# directory: nixpkgs builds them as `pkgs.makeLinuxHeaders { inherit
# (pkgs.linuxKernel.kernels.linux_6_12) src version; }`. Needs bindgen-cli
# 0.72.1 and rustfmt on the PATH. Integer types are fixed-width, so the
# definitions serve every Linux target; the layout assertions hold x86_64's,
# where the merge queue tests, and compile only there.
set -eu
cd "$(dirname "$0")"
include=${1:?pass the kernel UAPI include directory holding linux/videodev2.h}
echo '#include <linux/videodev2.h>' >wrapper.h
trap 'rm -f wrapper.h' EXIT
bindgen wrapper.h \
    --no-doc-comments \
    --allowlist-type 'v4l2.*' \
    --allowlist-var 'V4L2_.*' \
    --blocklist-type '(timeval|timespec|__time_t|__suseconds_t|__syscall_slong_t)' \
    --raw-line 'pub use libc::{timespec, timeval};' \
    -o videodev2.rs \
    -- -I"$include"
# Gate the layout assertions to x86_64 Linux in place of bindgen's outer allow, which the
# workspace lints reject; mod.rs allows those clippy lints.
sed -i 's/^#\[allow(clippy::unnecessary_operation, clippy::identity_op)\]$/#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]/' videodev2.rs
rustfmt --edition 2024 videodev2.rs
