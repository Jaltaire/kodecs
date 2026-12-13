//! Auto-generated bindings to NVIDIA Video Codec SDK.
//!
//! The bindings were generated from the vendored headers with
//! [bindgen](https://github.com/rust-lang/rust-bindgen):
//! `linux_sys/bindgen.sh` regenerates the NVENC ones, and the upstream
//! `nvidia-video-codec-sdk` repo holds the scripts for the NVDEC ones.
//!
//! Every NVENC enum, such as [`NVENCSTATUS`](nvEncodeAPI::NVENCSTATUS), is an
//! integer newtype, so a value newer than these headers is still valid.

mod guid;
mod version;

// The bindgen output is plain C-ABI type/enum/fn-pointer definitions generated
// for Linux, the only target that loads the driver. They compile on every
// target, so the crate builds elsewhere as a stub that never loads NVENC.
// Their layout tests are gated to Linux (`linux_sys/bindgen.sh` re-applies it): on
// Windows `c_ulong` is 32-bit, so the Linux offsets don't hold there.
#[expect(clippy::allow_attributes, reason = "bindgen output")]
#[allow(warnings, reason = "bindgen output")]
#[rustfmt::skip]
mod linux_sys;
pub use linux_sys::*;
