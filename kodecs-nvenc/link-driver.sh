#!/usr/bin/env bash
# Links the host's NVIDIA driver libraries into DEST, so a Nix shell can load them through
# LD_LIBRARY_PATH without the whole host directory shadowing the shell's libc. Shared by
# `just nvidia` and the H.264 harness's encode.sh.
#
#   link-driver.sh DEST LIBRARY...
#
# LIBRARY names are the ones the caller needs; the libraries the host's driver layout additionally
# requires are linked too. KODECS_NVIDIA_DRIVER_DIR overrides the host directory, such as with
# /usr/lib64.
set -euo pipefail

usage="usage: link-driver.sh DEST LIBRARY..."
dest=${1:?$usage}
shift

if [[ -e /dev/dxg ]]; then
	# WSL2, NixOS-WSL included, exposes the GPU through /dev/dxg and mounts its driver libraries
	# here, not in /run/opengl-driver. Its libcuda reaches the GPU through libdxcore, its
	# libnvidia-encode links libnvcuvid, and the driver ships no PTX JIT compiler.
	host_dir=/usr/lib/wsl/lib
	extra=(libdxcore.so libnvcuvid.so.1)
else
	if [[ -e /etc/NIXOS ]]; then
		host_dir=/run/opengl-driver/lib
	else
		host_dir=/usr/lib/x86_64-linux-gnu
	fi
	# CUDA loads the PTX JIT compiler at runtime.
	extra=(libnvidia-ptxjitcompiler.so.1)
fi
host_dir=${KODECS_NVIDIA_DRIVER_DIR:-$host_dir}

if [[ ! -d $host_dir ]]; then
	echo "missing NVIDIA driver directory $host_dir: set KODECS_NVIDIA_DRIVER_DIR" >&2
	exit 1
fi
# The links point into the host directory, so a relative path would resolve against DEST.
host_dir=$(cd -- "$host_dir" && pwd)

for library in "$@" "${extra[@]}"; do
	if [[ ! -f $host_dir/$library ]]; then
		echo "missing NVIDIA driver library $host_dir/$library: set KODECS_NVIDIA_DRIVER_DIR" >&2
		exit 1
	fi
	ln -sf "$host_dir/$library" "$dest/$library"
done
