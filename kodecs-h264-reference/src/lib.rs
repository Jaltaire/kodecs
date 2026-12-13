#![warn(missing_docs)]

//! OpenH264 and FFmpeg as reference H.264 decoders for kodecs-h264, behind
//! `kodecs_h264_harness::Decoder`, and x264 and OpenH264 as reference encoders, behind
//! `kodecs_h264_harness::Encoder`, with libvmaf to score them.
//!
//! `tests/conformance.rs` checks each decoder against the conformance streams, [`fuzz`] feeds the
//! same bytes to a candidate and to FFmpeg, and `benches/decode.rs` times them. [`h265`] checks
//! kodecs-h265's parameter set and slice header parsing against FFmpeg's.
//! `tests/encode.rs` checks every encoder's streams against its reconstruction in every decoder,
//! `benches/encode.rs` measures their latency and speed, and `examples/compression.rs` their
//! BD-rates, each over the [`lineup`]. The crate sits outside
//! the workspace's default members, so `just ci` only lints it, on Linux, never loading OpenH264 or
//! linking libavcodec, x264, or libvmaf; `just reference` checks and tests it.

pub mod ffmpeg;
pub mod fuzz;
pub mod h265;
pub mod lineup;
pub mod openh264;
mod sys;
pub mod vmaf;
pub mod x264;
