#!/usr/bin/env bash
# Regenerate the Linux NVENC bindings from ../headers, adapted from upstream's
# src/sys/linux_sys/bindgen.sh. cuviddec.rs and nvcuvid.rs stay as upstream
# generated them: their headers include CUDA's cuda.h, which is not vendored.
# Needs bindgen-cli 0.65.1 on PATH (newer versions reformat the whole output)
# and libclang with C headers; with Nix:
#
#   cargo install --locked --root .tmp/bindgen bindgen-cli --version 0.65.1
#   nix shell nixpkgs#llvmPackages.libclang nixpkgs#clang nixpkgs#glibc.dev nixpkgs#rustfmt \
#     --command bash -c 'PATH="$PWD/.tmp/bindgen/bin:$PATH" kodecs-nvenc/src/sys/linux_sys/bindgen.sh'
#
# Output matches the vendored files up to rustfmt version differences, so
# review the diff and keep only semantic changes.
set -euo pipefail
cd "$(dirname "$0")"

if [[ -z "${LIBCLANG_PATH:-}" ]]; then
	LIBCLANG_PATH="$(dirname "$(find /nix/store -maxdepth 3 -name libclang.so -print -quit 2>/dev/null)")"
	export LIBCLANG_PATH
fi
if [[ -z "${BINDGEN_EXTRA_CLANG_ARGS:-}" ]]; then
	glibc="$(dirname "$(find /nix/store -maxdepth 3 -path '*-glibc-*-dev/include/stdlib.h' -print -quit 2>/dev/null)")"
	BINDGEN_EXTRA_CLANG_ARGS="-isystem $(clang -print-resource-dir)/include -isystem $glibc"
	export BINDGEN_EXTRA_CLANG_ARGS
fi

# Format with rustfmt's defaults, not the repository's style.
rustfmt_config="$(mktemp)"
trap 'rm -f "$rustfmt_config"' EXIT
echo 'edition = "2018"' > "$rustfmt_config"

common=(
	--default-enum-style=rust
	--no-doc-comments
	--with-derive-default
	--with-derive-eq
	--with-derive-hash
	--with-derive-ord
	--use-core
	--merge-extern-blocks
	--sort-semantically
	--rustfmt-configuration-file "$rustfmt_config"
)

# Integer newtypes, not Rust enums: the driver may return status codes newer
# than these headers, and the zero-filled `Default`s hold 0 in enums with no
# zero variant; either would be undefined behavior in a Rust enum.
bindgen \
	--allowlist-type 'NVENC.*' \
	--allowlist-type 'NV_ENC.*' \
	--allowlist-type 'NV_ENCODE.*' \
	--allowlist-type GUID \
	--allowlist-type 'PENV.*' \
	--allowlist-function 'NvEncodeAPI.*' \
	--allowlist-function 'NvEnc.*' \
	--allowlist-var 'NVENC.*' \
	--allowlist-var 'NV_ENC.*' \
	--allowlist-var 'NV_MAX.*' \
	--blocklist-item 'NV_ENC_\w+_GUID' \
	--blocklist-file '.*/cuda\.h' \
	--blocklist-file '.*/std.*\.h' \
	--blocklist-file '.*/cuviddec\.h' \
	--must-use-type NVENCSTATUS \
	--newtype-enum '_?(NVENCSTATUS|NV_ENC_PARAMS_FRAME_FIELD_MODE|NV_ENC_STATE_RESTORE_TYPE|NV_ENC_PIC_STRUCT)' \
	"${common[@]}" \
	--output nvEncodeAPI.rs ../headers/nvEncodeAPI.h

# The prelude that makes the bindings compile.
sed -i '1i pub use super::super::version::*;\npub use super::super::guid::*;' nvEncodeAPI.rs
# Layout tests hold only where the Linux offsets do (`c_ulong` is 32-bit on Windows).
sed -i 's/^#\[test\]$/#[cfg(target_os = "linux")]\n#[test]/' nvEncodeAPI.rs
