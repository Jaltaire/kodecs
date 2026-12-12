//! SILK's float signal processing, from silk/float/SigProc_FLP.h and the float leaf functions:
//! autocorrelation_FLP.c, warped_autocorrelation_FLP.c, burg_modified_FLP.c, schur_FLP.c,
//! k2a_FLP.c, bwexpander_FLP.c, LPC_inv_pred_gain_FLP.c, LPC_analysis_filter_FLP.c,
//! LTP_analysis_filter_FLP.c, find_LTP_FLP.c, corrMatrix_FLP.c, residual_energy_FLP.c,
//! energy_FLP.c, inner_product_FLP.c, and apply_sine_window_FLP.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::fixed::sat16;
use super::super::{LTP_ORDER, MAX_FRAME_LENGTH, MAX_LPC_ORDER, MAX_NB_SUBFR};
use super::MAX_SHAPE_LPC_ORDER;
use crate::kernels::Isa;

/// `SILK_MAX_ORDER_LPC`: the highest order Schur and Burg take.
const MAX_ORDER_LPC: usize = 24;
/// `FIND_LPC_COND_FAC`: white noise added to Burg's correlations, relative to the energy.
const FIND_LPC_COND_FAC: f32 = 1e-5;
/// `MAX_PREDICTION_POWER_GAIN`.
pub(super) const MAX_PREDICTION_POWER_GAIN: f32 = 1e4;
/// `LTP_CORR_INV_MAX`.
const LTP_CORR_INV_MAX: f32 = 0.03;
/// `PI` in SigProc_FLP.h, whose `3.1415926536f` rounds to this same float.
const PI: f32 = core::f32::consts::PI;

/// `silk_float2int`: round to nearest, ties to even, as `lrintf`.
pub(super) fn float2int(x: f32) -> i32 {
	crate::safe::math::float2int(x)
}

/// `silk_log2`: `3.32192809488736 * log10(x)`, in double precision, as a float.
#[expect(
	clippy::approx_constant,
	reason = "C's literal, which is not the closest double to log2(10)"
)]
pub(super) fn log2(x: f64) -> f32 {
	(3.32192809488736 * x.log10()) as f32
}

/// `silk_sigmoid`.
pub(super) fn sigmoid(x: f32) -> f32 {
	(1.0 / (1.0 + f64::from(-x).exp())) as f32
}

/// `silk_short2float_array`.
pub(super) fn short2float(out: &mut [f32], input: &[i16]) {
	for (out, &x) in out.iter_mut().zip(input) {
		*out = f32::from(x);
	}
}

/// `silk_float2short_array`: round and saturate.
pub(super) fn float2short(out: &mut [i16], input: &[f32]) {
	for (out, &x) in out.iter_mut().zip(input) {
		*out = sat16(float2int(x));
	}
}

/// `silk_inner_product_FLP` over `a.len()` samples, accumulated in double precision.
pub(super) fn inner_product(a: &[f32], b: &[f32]) -> f64 {
	let (a4, a_tail) = a.as_chunks::<4>();
	let (b4, b_tail) = b[..a.len()].as_chunks::<4>();
	let mut result = 0.0f64;
	for (a, b) in a4.iter().zip(b4) {
		result += f64::from(a[0]) * f64::from(b[0])
			+ f64::from(a[1]) * f64::from(b[1])
			+ f64::from(a[2]) * f64::from(b[2])
			+ f64::from(a[3]) * f64::from(b[3]);
	}
	for (&a, &b) in a_tail.iter().zip(b_tail) {
		result += f64::from(a) * f64::from(b);
	}
	result
}

/// `silk_energy_FLP`, accumulated in double precision.
pub(super) fn energy(x: &[f32]) -> f64 {
	inner_product(x, x)
}

/// `silk_autocorrelation_FLP`: `results.len()` correlation taps of `input`.
pub(super) fn autocorrelation(results: &mut [f32], input: &[f32]) {
	let len = input.len();
	for (i, result) in results.iter_mut().take(len).enumerate() {
		*result = inner_product(&input[..len - i], &input[i..]) as f32;
	}
}

/// `silk_warped_autocorrelation_FLP`: `corr.len()` taps (an even order, plus one).
pub(super) fn warped_autocorrelation(corr: &mut [f32], input: &[f32], warping: f32) {
	let order = corr.len() - 1;
	assert!(
		order & 1 == 0 && order <= MAX_SHAPE_LPC_ORDER,
		"warped autocorrelation order {order}"
	);
	let warping = f64::from(warping);
	let mut state = [0.0f64; MAX_SHAPE_LPC_ORDER + 1];
	let mut c = [0.0f64; MAX_SHAPE_LPC_ORDER + 1];
	for &x in input {
		let mut tmp1 = f64::from(x);
		for i in (0..order).step_by(2) {
			// Two multiplies rather than one, as C writes it to shorten the dependency chain.
			let tmp2 = state[i] + warping * state[i + 1] - warping * tmp1;
			state[i] = tmp1;
			c[i] += state[0] * tmp1;
			tmp1 = state[i + 1] + warping * state[i + 2] - warping * tmp2;
			state[i + 1] = tmp2;
			c[i + 1] += state[0] * tmp2;
		}
		state[order] = tmp1;
		c[order] += state[0] * tmp1;
	}
	for (corr, &c) in corr.iter_mut().zip(&c) {
		*corr = c as f32;
	}
}

/// `silk_max_float` on doubles, as C's conditional (not `f64::max`, which differs on NaN).
fn max_f64(a: f64, b: f64) -> f64 {
	if a > b { a } else { b }
}

/// `silk_min_float`.
pub(super) fn min_float(a: f32, b: f32) -> f32 {
	if a < b { a } else { b }
}

/// `silk_max_float`.
pub(super) fn max_float(a: f32, b: f32) -> f32 {
	if a > b { a } else { b }
}

/// `silk_schur_FLP`: reflection coefficients of order `refl.len()` from `auto_corr` (one
/// longer), returning the residual energy.
pub(super) fn schur(refl: &mut [f32], auto_corr: &[f32]) -> f32 {
	let order = refl.len();
	assert!(order <= MAX_ORDER_LPC, "Schur order {order}");
	let mut c = [[0.0f64; 2]; MAX_ORDER_LPC + 1];
	for (c, &a) in c.iter_mut().zip(&auto_corr[..=order]) {
		*c = [f64::from(a); 2];
	}
	for k in 0..order {
		let rc_tmp = -c[k + 1][0] / max_f64(c[0][1], f64::from(1e-9f32));
		refl[k] = rc_tmp as f32;
		for n in 0..order - k {
			let ctmp1 = c[n + k + 1][0];
			let ctmp2 = c[n][1];
			c[n + k + 1][0] = ctmp1 + ctmp2 * rc_tmp;
			c[n][1] = ctmp2 + ctmp1 * rc_tmp;
		}
	}
	c[0][1] as f32
}

/// `silk_k2a_FLP`: prediction coefficients from reflection coefficients of the same order.
pub(super) fn k2a(a: &mut [f32], rc: &[f32]) {
	let a = &mut a[..rc.len()];
	for (k, &rck) in rc.iter().enumerate() {
		for n in 0..(k + 1) >> 1 {
			let tmp1 = a[n];
			let tmp2 = a[k - n - 1];
			a[n] = tmp1 + tmp2 * rck;
			a[k - n - 1] = tmp2 + tmp1 * rck;
		}
		a[k] = -rck;
	}
}

/// `silk_bwexpander_FLP`: chirp `ar` by `chirp`.
pub(super) fn bwexpander(ar: &mut [f32], chirp: f32) {
	let mut cfac = chirp;
	let (last, rest) = ar.split_last_mut().expect("an empty filter");
	for a in rest {
		*a *= cfac;
		cfac *= chirp;
	}
	*last *= cfac;
}

/// Which half of a sine window [`apply_sine_window`] uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Window {
	/// Type 1: from 0 to pi/2.
	Rising,
	/// Type 2: from pi/2 to pi.
	Falling,
}

/// `silk_apply_sine_window_FLP` over `out.len()` samples, a multiple of 4.
pub(super) fn apply_sine_window(out: &mut [f32], input: &[f32], window: Window) {
	let length = out.len();
	assert!(length & 3 == 0, "sine window length {length}");
	let freq = PI / (length + 1) as f32;
	// Approximates 2 * cos(f).
	let c = 2.0f32 - freq * freq;
	let (mut s0, mut s1) = match window {
		// sin(0) and an approximation of sin(f).
		Window::Rising => (0.0f32, freq),
		// cos(0) and an approximation of cos(f).
		Window::Falling => (1.0f32, 0.5f32 * c),
	};
	// sin(n*f) = 2 * cos(f) * sin((n-1)*f) - sin((n-2)*f), four samples at a time.
	for (out, x) in out.as_chunks_mut::<4>().0.iter_mut().zip(input.as_chunks::<4>().0) {
		out[0] = x[0] * 0.5 * (s0 + s1);
		out[1] = x[1] * s1;
		s0 = c * s1 - s0;
		out[2] = x[2] * 0.5 * (s1 + s0);
		out[3] = x[3] * s0;
		s1 = c * s0 - s1;
	}
}

/// `silk_LPC_analysis_filter_FLP`: the residual of `s` under `pred_coef` (order 6, 8, 10,
/// 12, or 16) into `r` (`r.len()` samples), zeroing the first `pred_coef.len()`.
pub(super) fn lpc_analysis_filter(r: &mut [f32], pred_coef: &[f32], s: &[f32]) {
	let isa = Isa::detect();
	match pred_coef.len() {
		6 => isa.run(lpc_analysis_filter_order::<6>(r, pred_coef, s)),
		8 => isa.run(lpc_analysis_filter_order::<8>(r, pred_coef, s)),
		10 => isa.run(lpc_analysis_filter_order::<10>(r, pred_coef, s)),
		12 => isa.run(lpc_analysis_filter_order::<12>(r, pred_coef, s)),
		16 => isa.run(lpc_analysis_filter_order::<16>(r, pred_coef, s)),
		order => panic!("LPC order {order}"),
	}
}

/// [`lpc_analysis_filter`] at order `ORDER`, a kernel: unrolled, each output is independent of
/// the others, so the wider build computes several at once.
fn lpc_analysis_filter_order<const ORDER: usize>(r: &mut [f32], pred_coef: &[f32], s: &[f32]) -> impl FnOnce() {
	#[inline(always)]
	move || {
		let coef: &[f32; ORDER] = pred_coef.try_into().expect("ORDER coefficients");
		assert!(ORDER <= r.len(), "LPC order {ORDER} exceeds length {}", r.len());
		let s = &s[..r.len()];
		// C unrolls each order into one expression; summing left to right is the same.
		for (ix, r) in r.iter_mut().enumerate().skip(ORDER) {
			let history: &[f32; ORDER] = s[ix - ORDER..ix].try_into().expect("ORDER samples");
			let mut pred = history[ORDER - 1] * coef[0];
			for j in 1..ORDER {
				pred += history[ORDER - 1 - j] * coef[j];
			}
			*r = s[ix] - pred;
		}
		r[..ORDER].fill(0.0);
	}
}

/// `silk_burg_modified_FLP`: prediction coefficients of order `a.len()` from `nb_subfr`
/// stacked subframes of `subfr_length` samples (each including `a.len()` preceding samples),
/// returning the residual energy.
pub(super) fn burg_modified(a: &mut [f32], x: &[f32], min_inv_gain: f32, subfr_length: usize, nb_subfr: usize) -> f32 {
	/// `MAX_FRAME_SIZE`: 4 subframes of 5 ms at 16 kHz, each with 16 preceding samples.
	const MAX_FRAME_SIZE: usize = 384;
	let d = a.len();
	assert!(d <= MAX_ORDER_LPC && subfr_length * nb_subfr <= MAX_FRAME_SIZE);
	let x = &x[..nb_subfr * subfr_length];
	let cond_fac = f64::from(FIND_LPC_COND_FAC);
	let min_inv_gain = f64::from(min_inv_gain);

	// Autocorrelations, summed over subframes.
	let mut c0 = energy(x);
	let mut c_first_row = [0.0f64; MAX_ORDER_LPC];
	for x in x.chunks_exact(subfr_length) {
		for n in 1..=d {
			c_first_row[n - 1] += inner_product(&x[..subfr_length - n], &x[n..]);
		}
	}
	let mut c_last_row = c_first_row;

	let mut caf = [0.0f64; MAX_ORDER_LPC + 1];
	let mut cab = [0.0f64; MAX_ORDER_LPC + 1];
	let mut af = [0.0f64; MAX_ORDER_LPC];
	caf[0] = c0 + cond_fac * c0 + f64::from(1e-9f32);
	cab[0] = caf[0];
	let mut inv_gain = 1.0f64;
	let mut reached_max_gain = false;
	for n in 0..d {
		// Update the first row of the correlation matrix (without its first element), the
		// last row (without its last element, reversed), C * Af, and C * flipud(Af) (reversed).
		for x in x.chunks_exact(subfr_length) {
			let mut tmp1 = f64::from(x[n]);
			let mut tmp2 = f64::from(x[subfr_length - n - 1]);
			for k in 0..n {
				// Single-precision products, as C multiplies two floats.
				c_first_row[k] -= f64::from(x[n] * x[n - k - 1]);
				c_last_row[k] -= f64::from(x[subfr_length - n - 1] * x[subfr_length - n + k]);
				let atmp = af[k];
				tmp1 += f64::from(x[n - k - 1]) * atmp;
				tmp2 += f64::from(x[subfr_length - n + k]) * atmp;
			}
			for k in 0..=n {
				caf[k] -= tmp1 * f64::from(x[n - k]);
				cab[k] -= tmp2 * f64::from(x[subfr_length - n + k - 1]);
			}
		}
		let mut tmp1 = c_first_row[n];
		let mut tmp2 = c_last_row[n];
		for k in 0..n {
			let atmp = af[k];
			tmp1 += c_last_row[n - k - 1] * atmp;
			tmp2 += c_first_row[n - k - 1] * atmp;
		}
		caf[n + 1] = tmp1;
		cab[n + 1] = tmp2;

		// The numerator and denominator of the next reflection coefficient.
		let mut num = cab[n + 1];
		let mut nrg_b = cab[0];
		let mut nrg_f = caf[0];
		for k in 0..n {
			let atmp = af[k];
			num += cab[n - k] * atmp;
			nrg_b += cab[k + 1] * atmp;
			nrg_f += caf[k + 1] * atmp;
		}

		let mut rc = -2.0 * num / (nrg_f + nrg_b);

		let tmp1 = inv_gain * (1.0 - rc * rc);
		if tmp1 <= min_inv_gain {
			// Hit the maximum prediction gain exactly, keeping the coefficient's sign.
			rc = (1.0 - min_inv_gain / inv_gain).sqrt();
			if num > 0.0 {
				rc = -rc;
			}
			inv_gain = min_inv_gain;
			reached_max_gain = true;
		} else {
			inv_gain = tmp1;
		}

		for k in 0..(n + 1) >> 1 {
			let tmp1 = af[k];
			let tmp2 = af[n - k - 1];
			af[k] = tmp1 + rc * tmp2;
			af[n - k - 1] = tmp2 + rc * tmp1;
		}
		af[n] = rc;

		if reached_max_gain {
			af[n + 1..d].fill(0.0);
			break;
		}

		for k in 0..=n + 1 {
			let tmp1 = caf[k];
			caf[k] += rc * cab[n + 1 - k];
			cab[n + 1 - k] += rc * tmp1;
		}
	}

	let nrg_f = if reached_max_gain {
		for (a, &af) in a.iter_mut().zip(&af) {
			*a = (-af) as f32;
		}
		// Subtract the energy of each subframe's preceding samples.
		for x in x.chunks_exact(subfr_length) {
			c0 -= energy(&x[..d]);
		}
		c0 * inv_gain
	} else {
		let mut nrg_f = caf[0];
		let mut tmp1 = 1.0f64;
		for k in 0..d {
			let atmp = af[k];
			nrg_f += caf[k + 1] * atmp;
			tmp1 += atmp * atmp;
			a[k] = (-atmp) as f32;
		}
		nrg_f - cond_fac * c0 * tmp1
	};
	nrg_f as f32
}

/// `silk_LTP_analysis_filter_FLP`, with C's input pointer at `x[start]`: the long-term
/// prediction residual of each subframe, with `pre_length` preceding samples, scaled by its
/// inverse gain.
#[expect(clippy::too_many_arguments, reason = "mirrors the C function")]
pub(super) fn ltp_analysis_filter(
	ltp_res: &mut [f32],
	x: &[f32],
	start: usize,
	b: &[f32; LTP_ORDER * MAX_NB_SUBFR],
	pitch_l: &[i32; MAX_NB_SUBFR],
	inv_gains: &[f32; MAX_NB_SUBFR],
	subfr_length: usize,
	nb_subfr: usize,
	pre_length: usize,
) {
	let len = subfr_length + pre_length;
	for (k, res) in ltp_res.chunks_exact_mut(len).take(nb_subfr).enumerate() {
		let pos = start + k * subfr_length;
		let lag = usize::try_from(pitch_l[k]).expect("a negative pitch lag");
		// C's `x_lag_ptr[LTP_ORDER / 2 - j]`, which starts at `x_ptr - lag`.
		let lagged = pos - lag - LTP_ORDER / 2;
		let btmp = &b[k * LTP_ORDER..(k + 1) * LTP_ORDER];
		let inv_gain = inv_gains[k];
		for (i, res) in res.iter_mut().enumerate() {
			let mut r = x[pos + i];
			for (j, &bj) in btmp.iter().enumerate() {
				r -= bj * x[lagged + i + LTP_ORDER - 1 - j];
			}
			*res = r * inv_gain;
		}
	}
}

/// `silk_corrVector_FLP`: `X' * t`, where column `lag` of X is `x` delayed by `lag` from
/// `x[xt.len() - 1]`, over `t.len()` samples.
fn corr_vector(x: &[f32], t: &[f32], xt: &mut [f32]) {
	let order = xt.len();
	for (lag, xt) in xt.iter_mut().enumerate() {
		let first = order - 1 - lag;
		*xt = inner_product(&x[first..first + t.len()], t) as f32;
	}
}

/// `silk_corrMatrix_FLP`: the `order` by `order` matrix `X' * X`, columns as in
/// [`corr_vector`], over `l` samples.
fn corr_matrix(x: &[f32], l: usize, order: usize, xx: &mut [f32]) {
	let at = |row: usize, col: usize| row * order + col;
	// C's ptr1 is x[order - 1], the first sample of column 0.
	let p1 = order - 1;
	let mut energy = energy(&x[p1..p1 + l]);
	xx[at(0, 0)] = energy as f32;
	for j in 1..order {
		// Single-precision arithmetic, as C computes on floats before widening.
		energy += f64::from(x[p1 - j] * x[p1 - j] - x[p1 + l - j] * x[p1 + l - j]);
		xx[at(j, j)] = energy as f32;
	}
	for lag in 1..order {
		// C's ptr2 is x[order - 1 - lag], the first sample of column `lag`.
		let p2 = p1 - lag;
		let mut energy = inner_product(&x[p1..p1 + l], &x[p2..]);
		xx[at(lag, 0)] = energy as f32;
		xx[at(0, lag)] = energy as f32;
		for j in 1..order - lag {
			energy += f64::from(x[p1 - j] * x[p2 - j] - x[p1 + l - j] * x[p2 + l - j]);
			xx[at(lag + j, j)] = energy as f32;
			xx[at(j, lag + j)] = energy as f32;
		}
	}
}

/// `silk_find_LTP_FLP`, with C's residual pointer at `r[start]`: the correlation matrices and
/// vectors that weight LTP quantization, per subframe.
pub(super) fn find_ltp(
	xx: &mut [f32; MAX_NB_SUBFR * LTP_ORDER * LTP_ORDER],
	x_x: &mut [f32; MAX_NB_SUBFR * LTP_ORDER],
	r: &[f32],
	start: usize,
	lag: &[i32; MAX_NB_SUBFR],
	subfr_length: usize,
	nb_subfr: usize,
) {
	let blocks = xx
		.as_chunks_mut::<{ LTP_ORDER * LTP_ORDER }>()
		.0
		.iter_mut()
		.zip(x_x.as_chunks_mut::<LTP_ORDER>().0);
	for (k, (xx, x_x)) in blocks.take(nb_subfr).enumerate() {
		let pos = start + k * subfr_length;
		let lag = usize::try_from(lag[k]).expect("a negative pitch lag");
		let lagged = &r[pos - (lag + LTP_ORDER / 2)..];
		corr_matrix(lagged, subfr_length, LTP_ORDER, xx);
		corr_vector(lagged, &r[pos..pos + subfr_length], x_x);
		let xx_energy = energy(&r[pos..pos + subfr_length + LTP_ORDER]) as f32;
		let floor = LTP_CORR_INV_MAX * 0.5 * (xx[0] + xx[LTP_ORDER * LTP_ORDER - 1]) + 1.0;
		let temp = 1.0f32 / if xx_energy > floor { xx_energy } else { floor };
		// silk_scale_vector_FLP.
		for v in xx.iter_mut().chain(x_x.iter_mut()) {
			*v *= temp;
		}
	}
}

/// `silk_residual_energy_FLP`: the residual energy of each subframe of `x` (each preceded by
/// `lpc_order` samples) under each half's coefficients, times its squared gain.
pub(super) fn residual_energy(
	nrgs: &mut [f32; MAX_NB_SUBFR],
	x: &[f32],
	a: &[[f32; MAX_LPC_ORDER]; 2],
	gains: &[f32; MAX_NB_SUBFR],
	subfr_length: usize,
	nb_subfr: usize,
	lpc_order: usize,
) {
	let mut lpc_res = [0.0f32; (MAX_FRAME_LENGTH + MAX_NB_SUBFR * MAX_LPC_ORDER) / 2];
	let shift = lpc_order + subfr_length;
	let lpc_res = &mut lpc_res[..2 * shift];
	// Filter each half to its residual, then measure each subframe's energy.
	for half in 0..nb_subfr / 2 {
		lpc_analysis_filter(lpc_res, &a[half][..lpc_order], &x[half * 2 * shift..]);
		for i in 0..2 {
			let k = half * 2 + i;
			let res = &lpc_res[lpc_order + i * shift..][..subfr_length];
			nrgs[k] = (f64::from(gains[k] * gains[k]) * energy(res)) as f32;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::kernels::noise;

	/// The LPC analysis filter's kernel, run with the CPU's SIMD, filters bit for bit as its
	/// scalar twin does at every order. On a CPU without SIMD that kernels use, both run the twin.
	#[test]
	fn lpc_analysis_kernel_matches_scalar() {
		fn check<const ORDER: usize>(s: &[f32], coef: &[f32]) {
			let run = |isa: Isa| {
				let mut r = vec![0.0f32; s.len()];
				isa.run(lpc_analysis_filter_order::<ORDER>(&mut r, &coef[..ORDER], s));
				r.iter().map(|r| r.to_bits()).collect::<Vec<_>>()
			};
			assert_eq!(run(Isa::BASELINE), run(Isa::detect()), "order {ORDER}");
		}
		let s: Vec<f32> = noise(333, 3).iter().map(|x| x * 30000.0).collect();
		let coef = noise(16, 4);
		check::<6>(&s, &coef);
		check::<8>(&s, &coef);
		check::<10>(&s, &coef);
		check::<12>(&s, &coef);
		check::<16>(&s, &coef);
	}
}
