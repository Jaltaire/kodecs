#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
header=${1:?path to alsa/asoundlib.h}
# Extract only calls used by the safe wrappers. The table requires every entry.
symbols=$(rg -o --no-filename 'snd_[a-z0-9_]+\(' src --glob '!alsa.rs' | tr -d '(' | sort -u | paste -sd'|')
bindgen "$header" --allowlist-function "($symbols)" --allowlist-var 'SND_(PCM|CTL)_NONBLOCK|SND_PCM_AUDIO_TSTAMP_TYPE_.*' \
    --allowlist-type snd_pcm_audio_tstamp_type_t --no-prepend-enum-name --dynamic-loading Symbols --dynamic-link-require-all --wrap-unsafe-ops \
    --no-doc-comments --blocklist-type 'timespec|pollfd|ssize_t' \
    --raw-line 'use libc::pollfd; use crate::pcm::timestamp::Buffer as timespec;' \
    -- -I"$(dirname "$(dirname "$header")")" > src/alsa.rs
# bindgen 0.72 emits the libloading 0.8 path bound. Pass its OsStr to 0.9.
sed -i 's/Library::new(path)/Library::new(path.as_ref())/' src/alsa.rs
# The layout assertions hold the x86_64 Linux ABI the merge queue tests on, so gate them there, in
# place of an outer allow the workspace lints reject; the module allows those clippy lints.
sed -i 's/^#\[allow(clippy::unnecessary_operation, clippy::identity_op)\]$/#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]/' src/alsa.rs
rustfmt --edition 2024 src/alsa.rs
