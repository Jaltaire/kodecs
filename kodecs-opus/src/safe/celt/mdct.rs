//! The forward MDCT and the inverse with windowed overlap-add, ported from libopus 1.6.1's
//! celt/mdct.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2008 Xiph.Org Foundation.

use super::OVERLAP;
use super::fft::{Cpx, fft_impl};
use super::tables::{FFT_STATES, MDCT_TWIDDLES, WINDOW};

/// The longest MDCT, whose halvings the shorter block sizes are.
const MAX_N: usize = 1920;

/// The FFT buffer of the longest MDCT, which [`forward`] and [`backward`] overwrite every
/// element of that they read, so one serves every call.
pub(super) type Scratch = [Cpx; MAX_N / 4];

/// Inverse-transform the `(1920 >> shift) / 2` coefficients `input[0], input[stride], ...` into
/// `out`, mirroring the overlap for TDAC against the old `out[..OVERLAP / 2]`.
///
/// Writes `out[..OVERLAP / 2 + n / 4 * 2]`, as libopus's `clt_mdct_backward` does.
pub(super) fn backward(input: &[f32], stride: usize, out: &mut [f32], shift: usize, scratch: &mut Scratch) {
	let mut n = MAX_N;
	let mut trig = &MDCT_TWIDDLES[..];
	for _ in 0..shift {
		n >>= 1;
		trig = &trig[n..];
	}
	let n2 = n >> 1;
	let n4 = n >> 2;
	let state = &FFT_STATES[shift];

	// Pre-rotate, storing in bit-reversed order with real and imaginary swapped, since this
	// runs a forward FFT where an inverse one belongs. The bit reversal is a permutation of
	// `..n4`, so this overwrites every element the FFT reads.
	for i in 0..n4 {
		let rev = state.bitrev[i] as usize;
		let x1 = input[2 * stride * i];
		let x2 = input[stride * (n2 - 1 - 2 * i)];
		let yr = x2 * trig[i] + x1 * trig[n4 + i];
		let yi = x1 * trig[i] - x2 * trig[n4 + i];
		scratch[rev] = Cpx { r: yi, i: yr };
	}
	let scratch = &mut scratch[..n4];
	fft_impl(state, scratch);

	// Post-rotate from both ends at once, in place. When n4 is odd the middle pair is
	// computed twice, the second time from the first's output.
	for i in 0..(n4 + 1) >> 1 {
		let (p0, p1) = (i, n4 - 1 - i);
		let (re, im) = (scratch[p0].i, scratch[p0].r);
		let (t0, t1) = (trig[i], trig[n4 + i]);
		let yr = re * t0 + im * t1;
		let yi = re * t1 - im * t0;
		let (re, im) = (scratch[p1].i, scratch[p1].r);
		scratch[p0].r = yr;
		scratch[p1].i = yi;
		let (t0, t1) = (trig[n4 - i - 1], trig[n2 - i - 1]);
		let yr = re * t0 + im * t1;
		let yi = re * t1 - im * t0;
		scratch[p1].r = yr;
		scratch[p0].i = yi;
	}
	let (pairs, _) = out[OVERLAP / 2..OVERLAP / 2 + n2].as_chunks_mut::<2>();
	for (pair, value) in pairs.iter_mut().zip(scratch.iter()) {
		*pair = [value.r, value.i];
	}

	// Mirror on both sides for TDAC.
	let windows = WINDOW.iter().zip(WINDOW.iter().rev()).take(OVERLAP / 2);
	for (front, (&w1, &w2)) in windows.enumerate() {
		let back = OVERLAP - 1 - front;
		let x1 = out[back];
		let x2 = out[front];
		out[front] = x2 * w2 - x1 * w1;
		out[back] = x2 * w1 + x1 * w2;
	}
}

/// Window and transform the `(1920 >> shift) / 2 + OVERLAP` samples of `input` into
/// `(1920 >> shift) / 2` coefficients at `out[0], out[stride], ...`, scaled by `4 / N`, as
/// libopus's `clt_mdct_forward` does.
pub(super) fn forward(input: &[f32], out: &mut [f32], shift: usize, stride: usize, scratch: &mut Scratch) {
	let mut n = MAX_N;
	let mut trig = &MDCT_TWIDDLES[..];
	for _ in 0..shift {
		n >>= 1;
		trig = &trig[n..];
	}
	let n2 = n >> 1;
	let n4 = n >> 2;
	let state = &FFT_STATES[shift];

	// Consider the input as four blocks [a, b, c, d]: window, shuffle, and fold them, then
	// pre-rotate and scale, in bit-reversed order for the FFT.
	let edge = OVERLAP.div_ceil(4);
	for i in 0..n4 {
		let x1 = OVERLAP / 2 + 2 * i;
		let x2 = n2 - 1 + OVERLAP / 2 - 2 * i;
		let (re, im) = if i < edge {
			// The real part is -d-cR, the imaginary -b+aR.
			let w1 = WINDOW[OVERLAP / 2 + 2 * i];
			let w2 = WINDOW[OVERLAP / 2 - 1 - 2 * i];
			(
				input[x1 + n2] * w2 + input[x2] * w1,
				input[x1] * w1 - input[x2 - n2] * w2,
			)
		} else if i < n4 - edge {
			// The real part is a-bR, the imaginary -c-dR, unwindowed.
			(input[x2], input[x1])
		} else {
			let k = i - (n4 - edge);
			let w1 = WINDOW[2 * k];
			let w2 = WINDOW[OVERLAP - 1 - 2 * k];
			(
				-(input[x1 - n2] * w1) + input[x2] * w2,
				input[x1] * w2 + input[x2 + n2] * w1,
			)
		};
		let (t0, t1) = (trig[i], trig[n4 + i]);
		let yr = re * t0 - im * t1;
		let yi = im * t0 + re * t1;
		scratch[state.bitrev[i] as usize] = Cpx {
			r: yr * state.scale,
			i: yi * state.scale,
		};
	}
	let scratch = &mut scratch[..n4];
	fft_impl(state, scratch);

	// Post-rotate, writing from both ends.
	for (i, value) in scratch.iter().enumerate() {
		let (t0, t1) = (trig[i], trig[n4 + i]);
		out[2 * stride * i] = value.i * t1 - value.r * t0;
		out[stride * (n2 - 1) - 2 * stride * i] = value.r * t1 + value.i * t0;
	}
}
