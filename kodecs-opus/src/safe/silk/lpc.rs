//! Linear prediction filters, from silk/LPC_inv_pred_gain.c, LPC_analysis_filter.c,
//! LPC_fit.c, bwexpander.c, and bwexpander_32.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::MAX_LPC_ORDER;
use super::fixed::{clz32, inverse32_varq, rshift_round, rshift_round64, sat16, smlabb, smmul, smulbb, smulww};

/// `SILK_FIX_CONST(0.99975, 24)`.
const A_LIMIT: i32 = 16_773_022;
/// `SILK_FIX_CONST(1.0 / MAX_PREDICTION_POWER_GAIN, 30)`, for a gain of 1e4.
const MIN_INV_GAIN_Q30: i32 = 107_374;

/// The inverse prediction gain of `a_q12` in Q30, or 0 when the filter is unstable.
pub(super) fn inverse_pred_gain(a_q12: &[i16]) -> i32 {
	const QA: u32 = 24;
	let mut a_qa = [0i32; MAX_LPC_ORDER];
	let mut dc_response = 0;
	for (a, &coef) in a_qa.iter_mut().zip(a_q12) {
		dc_response += i32::from(coef);
		*a = i32::from(coef) << (QA - 12);
	}
	// An unstable DC response needs no further work.
	if dc_response >= 4096 {
		return 0;
	}
	inverse_pred_gain_qa(&mut a_qa[..a_q12.len()])
}

fn inverse_pred_gain_qa(a: &mut [i32]) -> i32 {
	const QA: u32 = 24;
	let mul_frac_q31 = |a: i32, b: i32| rshift_round64(i64::from(a) * i64::from(b), 31) as i32;
	let mut inv_gain_q30 = 1 << 30;
	for k in (1..a.len()).rev() {
		if a[k] > A_LIMIT || a[k] < -A_LIMIT {
			return 0;
		}
		let rc_q31 = -(a[k] << (31 - QA));
		let rc_mult1_q30 = (1 << 30) - smmul(rc_q31, rc_q31);
		inv_gain_q30 = smmul(inv_gain_q30, rc_mult1_q30) << 2;
		if inv_gain_q30 < MIN_INV_GAIN_Q30 {
			return 0;
		}
		let mult2_q = 32 - clz32(rc_mult1_q30.abs());
		let rc_mult2 = inverse32_varq(rc_mult1_q30, mult2_q + 30);
		for n in 0..(k + 1) >> 1 {
			let tmp1 = a[n];
			let tmp2 = a[k - n - 1];
			let update = |x: i32, y: i32| {
				let product = i64::from(x.saturating_sub(mul_frac_q31(y, rc_q31))) * i64::from(rc_mult2);
				i32::try_from(rshift_round64(product, mult2_q as u32)).ok()
			};
			let Some(first) = update(tmp1, tmp2) else { return 0 };
			a[n] = first;
			let Some(second) = update(tmp2, tmp1) else { return 0 };
			a[k - n - 1] = second;
		}
	}
	if a[0] > A_LIMIT || a[0] < -A_LIMIT {
		return 0;
	}
	let rc_q31 = -(a[0] << (31 - QA));
	let rc_mult1_q30 = (1 << 30) - smmul(rc_q31, rc_q31);
	inv_gain_q30 = smmul(inv_gain_q30, rc_mult1_q30) << 2;
	if inv_gain_q30 < MIN_INV_GAIN_Q30 {
		return 0;
	}
	inv_gain_q30
}

/// Filter `input` by the prediction error filter `b_q12` into `out`, zeroing the first
/// `b_q12.len()` outputs.
pub(super) fn analysis_filter(out: &mut [i16], input: &[i16], b_q12: &[i16]) {
	let order = b_q12.len();
	debug_assert!(order >= 6 && order.is_multiple_of(2) && order <= input.len());
	for ix in order..input.len() {
		// Two wraps can cancel each other; only invalid streams wrap at all.
		let mut out32_q12 = 0i32;
		for (j, &b) in b_q12.iter().enumerate() {
			let x = i32::from(input[ix - 1 - j]);
			out32_q12 = if j == 0 {
				smulbb(x, b.into())
			} else {
				smlabb(out32_q12, x, b.into())
			};
		}
		let out32_q12 = (i32::from(input[ix]) << 12).wrapping_sub(out32_q12);
		out[ix] = sat16(rshift_round(out32_q12, 12));
	}
	out[..order].fill(0);
}

/// Convert `a_qin` (in Q`q_in`) to 16-bit Q12 coefficients, bandwidth expanding it so none
/// wraps.
pub(super) fn fit(a_q12: &mut [i16], a_qin: &mut [i32], q_out: u32, q_in: u32) {
	let shift = q_in - q_out;
	let mut iteration = 0;
	while iteration < 10 {
		let mut max_abs = 0;
		let mut index = 0;
		for (k, &a) in a_qin.iter().enumerate() {
			let abs = a.wrapping_abs();
			if abs > max_abs {
				max_abs = abs;
				index = k as i32;
			}
		}
		let max_abs = rshift_round(max_abs, shift);
		if max_abs <= i32::from(i16::MAX) {
			break;
		}
		// (i32::MAX >> 14) + i16::MAX.
		let max_abs = max_abs.min(163_838);
		// SILK_FIX_CONST(0.999, 16).
		let chirp_q16 = 65470 - ((max_abs - i32::from(i16::MAX)) << 14) / ((max_abs * (index + 1)) >> 2);
		bwexpander_32(a_qin, chirp_q16);
		iteration += 1;
	}
	if iteration == 10 {
		// Out of iterations: clip.
		for (out, a) in a_q12.iter_mut().zip(a_qin.iter_mut()) {
			*out = sat16(rshift_round(*a, shift));
			*a = i32::from(*out) << shift;
		}
	} else {
		for (out, &a) in a_q12.iter_mut().zip(a_qin.iter()) {
			*out = rshift_round(a, shift) as i16;
		}
	}
}

/// Chirp (bandwidth expand) 16-bit AR coefficients by `chirp_q16`.
pub(super) fn bwexpander(ar: &mut [i16], mut chirp_q16: i32) {
	let chirp_minus_one_q16 = chirp_q16 - 65536;
	// Rounding rather than silk_SMULWB, whose bias can make the filter unstable.
	let (last, rest) = ar.split_last_mut().expect("an AR filter has coefficients");
	for a in rest {
		*a = rshift_round(chirp_q16 * i32::from(*a), 16) as i16;
		chirp_q16 += rshift_round(chirp_q16 * chirp_minus_one_q16, 16);
	}
	*last = rshift_round(chirp_q16 * i32::from(*last), 16) as i16;
}

/// Chirp (bandwidth expand) 32-bit AR coefficients by `chirp_q16`.
pub(super) fn bwexpander_32(ar: &mut [i32], mut chirp_q16: i32) {
	let chirp_minus_one_q16 = chirp_q16 - 65536;
	let (last, rest) = ar.split_last_mut().expect("an AR filter has coefficients");
	for a in rest {
		*a = smulww(chirp_q16, *a);
		chirp_q16 += rshift_round(chirp_q16 * chirp_minus_one_q16, 16);
	}
	*last = smulww(chirp_q16, *last);
}
