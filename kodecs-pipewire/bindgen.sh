#!/usr/bin/env bash
# Regenerate with bindgen 0.72.1 and PipeWire 1.6.11 headers.
set -euo pipefail
cd "$(dirname "$0")"
include=${1:?pass the PipeWire include directory holding spa-0.2 and pipewire-0.3}
bindgen --no-prepend-enum-name --no-doc-comments --with-derive-eq \
  --no-partialeq 'spa_(hook|source|loop_(control|utils)_methods|loop_control_hooks)' \
  --blocklist-item 'SPA_TYPE_INFO_.*|SPA_AUDIO_FORMAT_(S|U|F)(16|18|20|24|24_32|32|64)(_OE)?' \
  --blocklist-type timespec --raw-line 'pub use libc::timespec;'  \
  --allowlist-type 'spa_(io_clock|io_type|pod(|_object|_prop|_choice|_parser|_builder)|callbacks|interface|hook_list|loop_(control|utils)(|_methods)|system|command|param_info|dict|hook|meta(|_type|_cursor|_region|_bitmap|_header|_videotransform)|data|buffer|chunk|audio_(info_raw|channel|format)|video_(flags|info|format|color_.*|transfer_function)|media_type|media_subtype|format|param_(type|buffers)|direction|data_type|choice_type)' \
  --allowlist-var 'SPA_(IO_(IN|OUT|ERR|HUP)|ASYNC_.*|DICT_FLAG_.*|TYPE_.*|POD_PROP_FLAG_.*|META_.*|VIDEO_FLAG_.*|AUDIO_MAX_CHANNELS|CHOICE_.*|TYPE_OBJECT_.*)' \
  --blocklist-function '.*' --generate types,vars -o src/spa/sys.rs wrapper.h -- -I"$include/spa-0.2"
# The client's table holds only the calls the safe wrappers make; loading requires every entry.
symbols=$(grep -rhoE '\.pw_[a-z0-9_]+\)?\(' src --exclude sys.rs | tr -d '.()' | sort -u | paste -sd'|')
bindgen --no-prepend-enum-name --no-doc-comments --clang-macro-fallback \
  --allowlist-type 'pw_(buffer|context|core(|_info|_events|_methods)|loop|main_loop|metadata(|_events|_methods)|node(|_info|_events|_methods|_state)|permission|properties|proxy(|_events)|registry(|_events|_methods)|stream(|_control|_events|_flags|_state)|time)' \
  --allowlist-var 'PW_(ID_.*|PERM_.*|VERSION_.*|KEY_.*|TYPE_INTERFACE_.*|(CORE|NODE)_CHANGE_MASK_.*)' \
  --allowlist-function "($symbols)" --dynamic-loading Symbols --dynamic-link-require-all --wrap-unsafe-ops \
  --blocklist-type 'spa_.*|timespec' --raw-line 'use crate::spa::sys::*;' \
  -o src/sys.rs pipewire.h -- -I"$include/pipewire-0.3" -I"$include/spa-0.2"
# The loader opens the library itself, to resolve optional symbols the table leaves out.
sed -i '/^\s*pub unsafe fn new</,/^\s*}$/d' src/sys.rs
# Opaque PipeWire objects are thread-affine, so keep them !Send and !Sync.
sed -i 's/^\t_unused: \[u8; 0\],$/\t_unused: [u8; 0],\n\t_marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,/' src/sys.rs
# Keep libloading out of the public API; only the crate's loader uses the table.
sed -i -e 's/^pub struct Symbols /pub(crate) struct Symbols /' \
  -e 's/^\(\s*\)pub unsafe fn from_library</\1pub(crate) unsafe fn from_library</' src/sys.rs
# The layout assertions hold the x86_64 Linux ABI the merge queue tests on, so gate them there, in
# place of an outer allow the workspace lints reject; the module allows those clippy lints.
sed -i 's/^#\[allow(clippy::unnecessary_operation, clippy::identity_op)\]$/#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]/' \
  src/sys.rs src/spa/sys.rs
rustfmt --edition 2024 src/sys.rs src/spa/sys.rs
