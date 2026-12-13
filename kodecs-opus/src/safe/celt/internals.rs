//! CELT's kernels on fixed input, for [`crate::internals`].

use super::comb::{Filter, comb_filter};
use super::fft::{Cpx, fft};
use super::mdct;
use super::pitch::pitch_xcorr;
use super::tables::{FFT_STATES, WINDOW};
use super::vq::pvq_search;
use super::{COMBFILTER_MINPERIOD, MAX_PERIOD, OVERLAP};
use crate::kernels::noise;

/// A kernel's call, owning its input and output.
pub(crate) type Run = Box<dyn FnMut() -> u64>;

/// Coefficients in a 20 ms frame's long MDCT at 48 kHz.
pub(crate) const MDCT: usize = 960;
/// The FFT inside [`MDCT`].
pub(crate) const FFT: usize = MDCT / 2;
/// Samples the comb filter runs over: a 20 ms frame.
pub(crate) const COMB: usize = 960;
/// The prefilter's coarse pitch search on a 20 ms frame: its samples, 4x decimated, and lags.
pub(crate) const XCORR: (usize, usize) = (MDCT >> 2, (MAX_PERIOD - 3 * COMBFILTER_MINPERIOD) >> 2);
/// The bands a PVQ search call codes, as (bins, pulses), from narrow to the widest.
pub(crate) const PVQ: [(usize, usize); 5] = [(4, 6), (8, 10), (16, 12), (32, 16), (176, 32)];

/// The forward MDCT of a 20 ms frame.
pub(crate) fn mdct_forward() -> Run {
	let input = noise(MDCT + OVERLAP, 1);
	let mut out = vec![0.0; MDCT];
	let mut scratch: mdct::Scratch = std::array::from_fn(|_| Cpx::default());
	Box::new(move || {
		mdct::forward(&input, &mut out, 0, 1, &mut scratch);
		u64::from(out[MDCT / 2].to_bits())
	})
}

/// The inverse MDCT of a 20 ms frame, with its overlap-add.
pub(crate) fn mdct_backward() -> Run {
	let input = noise(MDCT, 2);
	let mut out = vec![0.0; MDCT + OVERLAP];
	let mut scratch: mdct::Scratch = std::array::from_fn(|_| Cpx::default());
	Box::new(move || {
		// Overlap-add mixes in the last call's output, so it starts from the same each call.
		out[..OVERLAP].fill(0.0);
		mdct::backward(&input, 1, &mut out, 0, &mut scratch);
		u64::from(out[MDCT / 2].to_bits())
	})
}

/// The complex FFT of [`FFT`] points the long MDCT runs.
pub(crate) fn fft_forward() -> Run {
	let state = &FFT_STATES[0];
	assert_eq!(state.nfft, FFT);
	let input: Vec<Cpx> = noise(2 * FFT, 3)
		.as_chunks::<2>()
		.0
		.iter()
		.map(|&[r, i]| Cpx { r, i })
		.collect();
	let mut out = vec![Cpx::default(); FFT];
	Box::new(move || {
		fft(state, &input, &mut out);
		u64::from(out[FFT / 2].r.to_bits())
	})
}

/// The prefilter's comb filter over a 20 ms frame, cross-fading between two pitch periods.
pub(crate) fn comb() -> Run {
	let mut buf = noise(MAX_PERIOD + COMB, 4);
	let mut out = vec![0.0; COMB];
	let old = Filter {
		period: 300,
		gain: 0.4,
		tapset: 0,
	};
	let new = Filter {
		period: 420,
		gain: 0.6,
		tapset: 1,
	};
	Box::new(move || {
		comb_filter(&mut buf, MAX_PERIOD, Some(&mut out), COMB, old, new, Some(&WINDOW));
		u64::from(out[COMB / 2].to_bits())
	})
}

/// The prefilter's coarse pitch correlation over [`XCORR`].
pub(crate) fn xcorr() -> Run {
	let (len, lags) = XCORR;
	let x = noise(len, 5);
	let y = noise(len + lags, 6);
	let mut out = vec![0.0; lags];
	Box::new(move || {
		pitch_xcorr(&x, &y, &mut out);
		u64::from(out[lags / 2].to_bits())
	})
}

/// The PVQ search of every band in [`PVQ`].
pub(crate) fn pvq() -> Run {
	let inputs: Vec<Vec<f32>> = PVQ.iter().zip(7..).map(|(&(n, _), seed)| noise(n, seed)).collect();
	let mut x = vec![0.0; PVQ[PVQ.len() - 1].0];
	let mut iy = vec![0; x.len()];
	Box::new(move || {
		let mut sum = 0;
		for (&(n, k), input) in PVQ.iter().zip(&inputs) {
			// The search leaves `x` holding its absolute values.
			x[..n].copy_from_slice(input);
			sum += u64::from(pvq_search(&mut x[..n], &mut iy[..n], k).to_bits());
		}
		sum
	})
}
