//! SILK's kernels on fixed input, for [`crate::internals`].

use super::super::channel::SignalType;
use super::super::resampler::Resampler;
use super::super::{MAX_FRAME_LENGTH, MAX_NB_SUBFR, Rate};
use super::nsq::fixture::{Rng, config, frame, input, state};
use super::nsq::quantize;
use crate::kernels::noise;

/// A kernel's call, owning its input and output.
pub(crate) type Run = Box<dyn FnMut() -> u64>;

/// Samples in a 20 ms frame at 16 kHz, which the quantizer codes a call.
pub(crate) const NSQ: usize = 320;
/// Input samples the encoder's resampler takes a call: 20 ms at 48 kHz, to 16 kHz.
pub(crate) const RESAMPLE: usize = 960;

/// The delayed-decision quantizer on a voiced 20 ms wideband frame, with 4 paths, warping, and
/// order-24 noise shaping, as the encoder at its default complexity runs it.
pub(crate) fn nsq_del_dec() -> Run {
	let config = config(Rate::Khz16, MAX_NB_SUBFR, 4, true, 24);
	assert_eq!(config.frame_length, NSQ);
	let mut rng = Rng(0x5eed);
	let (control, indices) = frame(&mut rng, &config, SignalType::Voiced);
	let mut x = [0f32; MAX_FRAME_LENGTH];
	input(&mut rng, &mut x[..NSQ], control.pitch_l[0]);
	// Made here, so the quantizer keeps the instruction set this runs on.
	let mut nsq = state();
	let mut pulses = [0i8; MAX_FRAME_LENGTH];
	Box::new(move || {
		let mut indices = indices;
		quantize(&config, &control, &mut indices, &mut nsq, &mut pulses, &x[..NSQ]);
		pulses.iter().map(|&p| i64::from(p)).sum::<i64>() as u64
	})
}

/// The encoder's resampler from 48 to 16 kHz over a 20 ms frame.
pub(crate) fn resample() -> Run {
	let input: Vec<i16> = noise(RESAMPLE, 9).iter().map(|&v| (v * 16384.0) as i16).collect();
	let mut out = vec![0i16; RESAMPLE / 3];
	let mut resampler = Resampler::new(48_000, 16_000, true);
	Box::new(move || {
		resampler.process(&mut out, &input);
		out.iter().map(|&s| i64::from(s)).sum::<i64>() as u64
	})
}
