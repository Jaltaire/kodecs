//! The CELT encoder, and the decoder with its packet loss concealment, ported from libopus
//! 1.6.1's float build.
//! Copyright (c) 2007-2008 CSIRO, 2007-2010 Xiph.Org Foundation, and 2008 Gregory Maxwell.
//!
//! Only the standard 48 kHz mode with 2.5 ms short blocks exists here, as in libopus without
//! custom modes. Float arithmetic keeps libopus's evaluation order, so output matches a
//! scalar C build without floating-point contraction bit for bit.

mod bands;
mod coder;
mod comb;
mod cwrs;
mod decoder;
mod encoder;
mod energy;
mod fft;
#[cfg(feature = "internals")]
pub(crate) mod internals;
mod lpc;
pub(super) mod math;
mod mdct;
mod pitch;
mod rate;
mod tables;
mod vq;

pub(super) use decoder::{Decoder, Frame};
pub(super) use encoder::{Analysis, Bitrate, Encoder, SilkInfo};
pub(super) use fft::{Cpx, fft};
pub(super) use math::exp2;
pub(super) use pitch::pitch_xcorr;
pub(super) use tables::FFT_STATES;
pub(super) use tables::WINDOW;

/// Bands in the standard mode.
const BANDS: usize = 21;
/// The MDCT window overlap in samples.
const OVERLAP: usize = 120;
/// Samples in a 2.5 ms block at 48 kHz.
const SHORT_MDCT_SIZE: usize = 120;
/// log2 of the most short blocks a frame holds.
const MAX_LM: usize = 3;
/// Samples in the longest, 20 ms, frame at 48 kHz.
const MAX_FRAME: usize = SHORT_MDCT_SIZE << MAX_LM;
/// The longest pitch period the postfilter and concealment use.
const MAX_PERIOD: usize = 1024;
/// Samples of history the decoder keeps per channel, before the overlap.
const DECODE_BUFFER_SIZE: usize = 2048;
/// The order of the concealment's linear predictor.
const LPC_ORDER: usize = 24;
/// The shortest comb filter period.
const COMBFILTER_MINPERIOD: usize = 15;
/// The most bytes an Opus frame codes.
const MAX_FRAME_BYTES: usize = 1275;

/// Spreading strength for the folded and quantized spectrum.
const SPREAD_NONE: usize = 0;
const SPREAD_LIGHT: usize = 1;
const SPREAD_NORMAL: usize = 2;
const SPREAD_AGGRESSIVE: usize = 3;
