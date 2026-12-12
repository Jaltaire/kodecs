//! Linear prediction for packet loss concealment, from libopus's celt/celt_lpc.c.
//! Copyright (c) 2009-2010 Xiph.Org Foundation and 2008-2009 Gregory Maxwell.

use super::pitch::{pitch_xcorr, xcorr_kernel};

/// Levinson-Durbin recursion from autocorrelation `ac` (one longer than `lpc`).
#[expect(
	clippy::neg_cmp_op_on_partial_ord,
	reason = "a negated comparison also catches NaN, as libopus's does"
)]
pub(super) fn lpc(lpc: &mut [f32], ac: &[f32]) {
	let p = lpc.len();
	let mut error = ac[0];
	lpc.fill(0.0);
	// Written as libopus does, so a NaN energy also leaves the predictor at zero.
	if !(ac[0] > 1e-10) {
		return;
	}
	for i in 0..p {
		// This iteration's reflection coefficient.
		let mut rr = 0.0f32;
		for j in 0..i {
			rr += lpc[j] * ac[i - j];
		}
		rr += ac[i + 1];
		let r = -(rr / error);
		lpc[i] = r;
		for j in 0..(i + 1) >> 1 {
			let tmp1 = lpc[j];
			let tmp2 = lpc[i - 1 - j];
			lpc[j] = tmp1 + r * tmp2;
			lpc[i - 1 - j] = tmp2 + r * tmp1;
		}
		error = error - r * r * error;
		// Stop once the prediction gains 30 dB.
		if error <= 0.001 * ac[0] {
			break;
		}
	}
}

/// FIR filter `y[i] = x[i] + sum(num[j] * x[i-j-1])`, where `x` starts `num.len()` samples
/// into `buf`, after its history.
pub(super) fn fir(buf: &[f32], num: &[f32], y: &mut [f32]) {
	const MAX_ORDER: usize = super::LPC_ORDER;
	let ord = num.len();
	let n = y.len();
	let mut rnum = [0.0f32; MAX_ORDER];
	for (i, r) in rnum[..ord].iter_mut().enumerate() {
		*r = num[ord - i - 1];
	}
	let rnum = &rnum[..ord];
	let x = |i: usize| buf[ord + i];
	let mut i = 0;
	while i + 3 < n {
		let mut sum = [x(i), x(i + 1), x(i + 2), x(i + 3)];
		xcorr_kernel(rnum, &buf[i..], &mut sum, ord);
		y[i..i + 4].copy_from_slice(&sum);
		i += 4;
	}
	while i < n {
		let mut sum = x(i);
		for (j, &r) in rnum.iter().enumerate() {
			sum += r * buf[i + j];
		}
		y[i] = sum;
		i += 1;
	}
}

/// IIR filter `y[i] = x[i] - sum(den[j] * y[i-j-1])` in place, with `mem` holding the last
/// outputs, newest first.
pub(super) fn iir(xy: &mut [f32], den: &[f32; super::LPC_ORDER], mem: &mut [f32; super::LPC_ORDER]) {
	const ORD: usize = super::LPC_ORDER;
	const MAX_LEN: usize = super::MAX_FRAME + super::OVERLAP;
	let n = xy.len();
	let mut rden = [0.0f32; ORD];
	for (i, r) in rden.iter_mut().enumerate() {
		*r = den[ORD - i - 1];
	}
	let mut y = [0.0f32; MAX_LEN + ORD];
	for i in 0..ORD {
		y[i] = -mem[ORD - i - 1];
	}
	let mut i = 0;
	while i + 3 < n {
		// Unrolled by 4 as an FIR filter, then patched up for the feedback inside the block.
		let mut sum = [xy[i], xy[i + 1], xy[i + 2], xy[i + 3]];
		xcorr_kernel(&rden, &y[i..], &mut sum, ORD);
		y[i + ORD] = -sum[0];
		xy[i] = sum[0];
		sum[1] += y[i + ORD] * den[0];
		y[i + ORD + 1] = -sum[1];
		xy[i + 1] = sum[1];
		sum[2] += y[i + ORD + 1] * den[0];
		sum[2] += y[i + ORD] * den[1];
		y[i + ORD + 2] = -sum[2];
		xy[i + 2] = sum[2];
		sum[3] += y[i + ORD + 2] * den[0];
		sum[3] += y[i + ORD + 1] * den[1];
		sum[3] += y[i + ORD] * den[2];
		y[i + ORD + 3] = -sum[3];
		xy[i + 3] = sum[3];
		i += 4;
	}
	// libopus's remainder keeps the opposite sign convention for `y`; concealment lengths are
	// multiples of 4, so it never runs, but it stays as written to match C on any length.
	while i < n {
		let mut sum = xy[i];
		for j in 0..ORD {
			sum -= rden[j] * y[i + j];
		}
		y[i + ORD] = sum;
		xy[i] = sum;
		i += 1;
	}
	for i in 0..ORD {
		mem[i] = xy[n - i - 1];
	}
}

/// Autocorrelation of `x` at lags `0..ac.len()`, with `window` tapering both ends when given.
pub(super) fn autocorr(x: &[f32], ac: &mut [f32], window: Option<&[f32]>) {
	const MAX_N: usize = super::MAX_PERIOD;
	let n = x.len();
	let lag = ac.len() - 1;
	let mut windowed = [0.0f32; MAX_N];
	let xs = match window {
		None => x,
		Some(window) => {
			let xx = &mut windowed[..n];
			xx.copy_from_slice(x);
			for (i, &w) in window.iter().enumerate() {
				xx[i] = x[i] * w;
				xx[n - i - 1] = x[n - i - 1] * w;
			}
			&windowed[..n]
		}
	};
	let fast_n = n - lag;
	pitch_xcorr(&xs[..fast_n], xs, ac);
	for k in 0..=lag {
		let mut d = 0.0f32;
		for i in k + fast_n..n {
			d += xs[i] * xs[i - k];
		}
		ac[k] += d;
	}
}
