#!/usr/bin/env bash
# Regenerates src/bindings/libva.rs from the headers of the libva release below,
# and LICENSE.libva from its license. Needs git, bindgen-cli, and rustfmt on the
# PATH (`nix develop --command nix shell nixpkgs#rust-bindgen --command
# ./bindgen.sh`). Bump the tag to move the bindings to a newer libva.
#
# The C types the bindings use are fixed-width or symbolic (`c_char`), so one
# file serves every target. The exception is libva's own: its VPP structs pad to
# a constant size with a reserved array whose length depends on the pointer
# width, so both layouts are generated and the lines that differ go under a cfg.
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

tag=2.23.0
libva="$work/libva"
git clone --quiet --depth 1 --branch "$tag" https://github.com/intel/libva.git "$libva"
cp "$libva/COPYING" LICENSE.libva

# libva generates va_version.h from a template at build time, and installs
# va_drm.h beside va.h; stage both where `#include <va/...>` finds them.
mkdir -p "$work/va"
version() { sed -nE "s/^$1\s*=\s*([0-9]+).*/\1/p" "$libva/meson.build"; }
major=$(version va_api_major_version)
minor=$(version va_api_minor_version)
micro=$(version va_api_micro_version)
sed -e "s/@VA_API_MAJOR_VERSION@/$major/" -e "s/@VA_API_MINOR_VERSION@/$minor/" \
    -e "s/@VA_API_MICRO_VERSION@/$micro/" -e "s/@VA_API_VERSION@/$major.$minor.$micro/" \
    "$libva/va/va_version.h.in" >"$work/va/va_version.h"
cp "$libva/va/drm/va_drm.h" "$work/va/va_drm.h"

# Only what the crate names is generated, plus the types those pull in.
# Regenerating after a new libva call or constant means adding it here; the
# build fails until then.
functions=(
    vaBeginPicture vaCreateBuffer vaCreateConfig vaCreateContext vaCreateImage vaCreateSurfaces
    vaDeriveImage vaDestroyBuffer vaDestroyConfig vaDestroyContext vaDestroyImage vaDestroySurfaces
    vaEndPicture vaErrorStr vaExportSurfaceHandle vaGetConfigAttributes vaGetDisplayDRM vaGetImage
    vaInitialize vaMapBuffer vaMaxNumEntrypoints vaMaxNumImageFormats vaMaxNumProfiles vaPutImage
    vaQueryConfigEntrypoints vaQueryConfigProfiles vaQueryImageFormats vaQuerySurfaceAttributes
    vaQueryVendorString vaRenderPicture vaSyncSurface vaTerminate vaUnmapBuffer
)
types=(
    VABufferID VABufferType VACodedBufferSegment VAConfigAttrib VAConfigAttribType
    VAConfigAttribValEncHEVCBlockSizes VAConfigAttribValEncHEVCFeatures VAConfigID VAContextID
    VADRMPRIMESurfaceDescriptor VADisplay VAEncMiscParameterBuffer VAEncMiscParameterFrameRate
    VAEncMiscParameterHRD VAEncMiscParameterRateControl VAEncMiscParameterType
    VAEncPackedHeaderParameterBuffer VAEncPackedHeaderType VAEncPictureParameterBufferH264
    VAEncPictureParameterBufferHEVC VAEncSequenceParameterBufferH264
    VAEncSequenceParameterBufferHEVC VAEncSliceParameterBufferH264 VAEncSliceParameterBufferHEVC
    VAEntrypoint VAGenericValue VAGenericValueType VAIQMatrixBufferH264 VAIQMatrixBufferHEVC VAImage
    VAImageFormat VAPictureH264 VAPictureHEVC VAPictureParameterBufferH264
    VAPictureParameterBufferHEVC VAProcColorProperties VAProcColorStandardType
    VAProcPipelineParameterBuffer VAProfile VARectangle VASliceParameterBufferH264
    VASliceParameterBufferHEVC VAStatus VASurfaceAttrib VASurfaceAttribExternalBuffers
    VASurfaceAttribType VASurfaceID
)
vars=(
    VA_ATTRIB_NOT_SUPPORTED VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK VA_ENC_PACKED_HEADER_PICTURE
    VA_ENC_PACKED_HEADER_SEQUENCE VA_ENC_PACKED_HEADER_SLICE VA_EXPORT_SURFACE_COMPOSED_LAYERS
    VA_EXPORT_SURFACE_READ_ONLY VA_FOURCC_ARGB VA_FOURCC_BGRA VA_FOURCC_BGRX VA_FOURCC_I420
    VA_FOURCC_NV12 VA_FOURCC_P010 VA_FOURCC_RGBA VA_FOURCC_RGBX VA_FOURCC_XRGB VA_FOURCC_YUY2
    VA_FOURCC_YV12 VA_INVALID_ID VA_PICTURE_H264_INVALID VA_PICTURE_H264_LONG_TERM_REFERENCE
    VA_PICTURE_H264_SHORT_TERM_REFERENCE VA_PICTURE_HEVC_INVALID VA_PICTURE_HEVC_LONG_TERM_REFERENCE
    VA_PICTURE_HEVC_RPS_LT_CURR VA_PICTURE_HEVC_RPS_ST_CURR_AFTER VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE
    VA_PREDICTION_DIRECTION_BI_NOT_EMPTY VA_PROGRESSIVE VA_RC_CBR VA_RC_VBR VA_RT_FORMAT_RGB32
    VA_RT_FORMAT_YUV420 VA_RT_FORMAT_YUV420_10 VA_RT_FORMAT_YUV422 VA_SLICE_DATA_FLAG_ALL
    VA_SOURCE_RANGE_FULL VA_SOURCE_RANGE_REDUCED VA_STATUS_ERROR_DECODING_ERROR
    VA_STATUS_ERROR_INVALID_BUFFER
    VA_STATUS_ERROR_INVALID_IMAGE VA_STATUS_ERROR_INVALID_PARAMETER VA_STATUS_ERROR_OPERATION_FAILED VA_STATUS_SUCCESS
    VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2 VA_SURFACE_ATTRIB_MEM_TYPE_USER_PTR
    VA_SURFACE_ATTRIB_MEM_TYPE_V4L2 VA_SURFACE_ATTRIB_MEM_TYPE_VA VA_SURFACE_ATTRIB_SETTABLE
    VA_SURFACE_ATTRIB_USAGE_HINT_DECODER VA_SURFACE_ATTRIB_USAGE_HINT_DISPLAY
    VA_SURFACE_ATTRIB_USAGE_HINT_ENCODER VA_SURFACE_ATTRIB_USAGE_HINT_EXPORT
    VA_SURFACE_ATTRIB_USAGE_HINT_VPP_READ VA_SURFACE_ATTRIB_USAGE_HINT_VPP_WRITE
)
join() { local IFS='|'; echo "$*"; }

# `--dynamic-loading` emits a `Va` struct of function pointers that libloading
# resolves at runtime, rather than link-time externs, so libva is dlopen'd.
# `--dynamic-link-require-all` resolves every symbol at load, so a system libva
# older than these headers fails to load rather than panicking on the first
# call to a symbol it lacks. Freestanding, so the host's C library cannot change
# the output.
generate() {
    bindgen libva-wrapper.h \
        --rust-target 1.85 \
        --rust-edition 2021 \
        "${@:3}" \
        --with-derive-default \
        --with-derive-eq \
        --constified-enum-module 'VA.*' \
        --allowlist-function "$(join "${functions[@]}")" \
        --allowlist-type "$(join "${types[@]}")" \
        --allowlist-var "$(join "${vars[@]}")" \
        --dynamic-loading Va \
        --dynamic-link-require-all \
        --output "$2" \
        -- -I"$libva" -I"$work" -ffreestanding --target="$1"
}
# Layout assertions come from the wide pass alone, split out before the merge
# and appended after it behind the x86_64 Linux test gate, so the two passes
# still differ only in padding. The gate replaces bindgen's outer allow, which
# the workspace lints reject; bindings.rs allows those clippy lints.
generate x86_64-unknown-linux-gnu "$work/full.rs"
generate i686-unknown-linux-gnu "$work/narrow.rs" --no-layout-tests
assertion='#[allow(clippy::unnecessary_operation, clippy::identity_op)]'
awk -v start="$assertion" '$0 == start { skip = 1 } !skip { print } skip && $0 == "};" { skip = 0 }' \
    "$work/full.rs" >"$work/wide.rs"
awk -v start="$assertion" -v gate='#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]' \
    '$0 == start { skip = 1; print gate; next } skip { print } skip && $0 == "};" { skip = 0 }' \
    "$work/full.rs" >"$work/layout.rs"
# Bindgen emits one per struct; none means its output changed shape.
grep -q '^const _: () = {$' "$work/layout.rs"

# Only the reserved padding may differ; anything else needs a look before it is
# papered over with a cfg.
unexpected=$(diff "$work/wide.rs" "$work/narrow.rs" | grep -E '^[<>]' | grep -vE '^[<>]\s*pub va_reserved: \[u(16|32); [0-9]+usize\],$' || true)
if [ -n "$unexpected" ]; then
    printf 'the bindings differ by pointer width in more than libva'"'"'s reserved padding:\n%s\n' "$unexpected" >&2
    exit 1
fi
# The condition libva's headers pad on: x86_64, or LP64.
wide='any(target_arch = "x86_64", all(target_pointer_width = "64", not(windows)))'
diff --unchanged-line-format='%L' \
    --old-line-format=$'\t#[cfg('"$wide"$')]\n%L' \
    --new-line-format=$'\t#[cfg(not('"$wide"$'))]\n%L' \
    "$work/wide.rs" "$work/narrow.rs" >"$work/merged.rs" || [ $? -eq 1 ]
# bindgen bounds `Va::new` by `AsRef<OsStr>`, which libloading 0.9's
# `Library::new` no longer accepts.
grep -qF 'P: AsRef<::std::ffi::OsStr>,' "$work/merged.rs"
sed 's/P: AsRef<::std::ffi::OsStr>,$/P: ::libloading::AsFilename,/' "$work/merged.rs" >src/bindings/libva.rs
cat "$work/layout.rs" >>src/bindings/libva.rs
