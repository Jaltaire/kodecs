//! Mid/side stereo encoding, from silk/stereo_LR_to_MS.c, stereo_find_predictor.c,
//! stereo_quant_pred.c, and stereo_encode_pred.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::fixed::{
	div32_varq, limit, rshift_round, sat16, smlabb, smlawb, smulbb, smulwb, sqrt_approx, sum_sqr_shift,
};
use super::super::stereo::HALF_SUB_STEP_Q16;
use super::super::tables::{
	STEREO_ONLY_CODE_MID_ICDF, STEREO_PRED_JOINT_ICDF, STEREO_PRED_QUANT_Q13, UNIFORM3_ICDF, UNIFORM5_ICDF,
};
use super::super::{MAX_FRAME_LENGTH, MAX_FRAMES_PER_PACKET};
use super::{LA_SHAPE_MS, range};

/// `STEREO_QUANT_SUB_STEPS`: levels between two table entries.
const QUANT_SUB_STEPS: usize = 5;
/// `STEREO_INTERP_LEN_MS`: how long the predictors and width interpolate from the previous frame's.
const INTERP_LEN_MS: usize = 8;
/// `SILK_FIX_CONST(STEREO_RATIO_SMOOTH_COEF, 16)`, for 20 ms frames.
const RATIO_SMOOTH_COEF_Q16: i32 = 655;
/// `SILK_FIX_CONST(STEREO_RATIO_SMOOTH_COEF / 2, 16)`, for 10 ms frames.
const RATIO_SMOOTH_COEF_10_MS_Q16: i32 = 328;

/// `stereo_enc_state`.
#[derive(Clone, Debug, Default)]
pub(super) struct State {
	pub pred_prev_q13: [i16; 2],
	pub s_mid: [i16; 2],
	pub s_side: [i16; 2],
	pub mid_side_amp_q0: [i32; 4],
	pub smth_width_q14: i16,
	pub width_prev_q14: i16,
	pub silent_side_len: i16,
	/// Each frame's predictor indices.
	pub pred_ix: [[[i8; 3]; 2]; MAX_FRAMES_PER_PACKET],
	/// Each frame's flag that only the mid channel is coded.
	pub mid_only_flags: [bool; MAX_FRAMES_PER_PACKET],
}

impl State {
	/// `silk_stereo_LR_to_MS` for frame `frame` of the packet: convert `x1` and `x2` (each
	/// `frame_length + 2` samples, from C's `x1 - 2`) from left/right to mid/side in place,
	/// writing [`Self::pred_ix`] and [`Self::mid_only_flags`] for the frame and splitting
	/// `total_rate_bps` into `mid_side_rates_bps`.
	#[expect(clippy::too_many_arguments, reason = "mirrors the C function")]
	pub fn lr_to_ms(
		&mut self,
		x1: &mut [i16],
		x2: &mut [i16],
		frame: usize,
		mid_side_rates_bps: &mut [i32; 2],
		mut total_rate_bps: i32,
		prev_speech_act_q8: i32,
		to_mono: bool,
		fs_khz: usize,
		frame_length: usize,
	) {
		let fs_khz_i32 = fs_khz as i32;
		// `x1` becomes the mid signal in place.
		let mid = &mut x1[..frame_length + 2];
		let mut side = [0i16; MAX_FRAME_LENGTH + 2];
		for n in 0..frame_length + 2 {
			let sum = i32::from(mid[n]) + i32::from(x2[n]);
			let diff = i32::from(mid[n]) - i32::from(x2[n]);
			mid[n] = rshift_round(sum, 1) as i16;
			side[n] = sat16(rshift_round(diff, 1));
		}

		// Buffering.
		mid[..2].copy_from_slice(&self.s_mid);
		side[..2].copy_from_slice(&self.s_side);
		self.s_mid.copy_from_slice(&mid[frame_length..frame_length + 2]);
		self.s_side.copy_from_slice(&side[frame_length..frame_length + 2]);

		// Low- and high-pass filter the mid and side signals.
		let mut lp_mid = [0i16; MAX_FRAME_LENGTH];
		let mut hp_mid = [0i16; MAX_FRAME_LENGTH];
		let mut lp_side = [0i16; MAX_FRAME_LENGTH];
		let mut hp_side = [0i16; MAX_FRAME_LENGTH];
		for n in 0..frame_length {
			let sum = rshift_round(
				(i32::from(mid[n]) + i32::from(mid[n + 2])) + (i32::from(mid[n + 1]) << 1),
				2,
			);
			lp_mid[n] = sum as i16;
			hp_mid[n] = (i32::from(mid[n + 1]) - sum) as i16;
		}
		for n in 0..frame_length {
			let sum = rshift_round(
				(i32::from(side[n]) + i32::from(side[n + 2])) + (i32::from(side[n + 1]) << 1),
				2,
			);
			lp_side[n] = sum as i16;
			hp_side[n] = (i32::from(side[n + 1]) - sum) as i16;
		}

		// Find energies and predictors.
		let is_10_ms_frame = frame_length == 10 * fs_khz;
		let smooth_coef_q16 = if is_10_ms_frame {
			RATIO_SMOOTH_COEF_10_MS_Q16
		} else {
			RATIO_SMOOTH_COEF_Q16
		};
		let smooth_coef_q16 = smulwb(smulbb(prev_speech_act_q8, prev_speech_act_q8), smooth_coef_q16);

		let (amp_lp, amp_hp) = self.mid_side_amp_q0.split_at_mut(2);
		let (lp_ratio_q14, lp_pred_q13) = find_predictor(
			&lp_mid[..frame_length],
			&lp_side[..frame_length],
			amp_lp.try_into().expect("two norms"),
			smooth_coef_q16,
		);
		let (hp_ratio_q14, hp_pred_q13) = find_predictor(
			&hp_mid[..frame_length],
			&hp_side[..frame_length],
			amp_hp.try_into().expect("two norms"),
			smooth_coef_q16,
		);
		let mut pred_q13 = [lp_pred_q13, hp_pred_q13];
		// The ratio of the norms of the residual and mid signals.
		let frac_q16 = smlabb(hp_ratio_q14, lp_ratio_q14, 3).min(1 << 16);

		// Split the bitrate between mid and side, possibly reducing the stereo width.
		// Subtract the approximate rate of the stereo parameters.
		total_rate_bps -= if is_10_ms_frame { 1200 } else { 600 };
		total_rate_bps = total_rate_bps.max(1);
		let min_mid_rate_bps = smlabb(2000, fs_khz_i32, 600);
		// By default, 8 parts for mid and 5 + 3 * frac for side.
		let frac_3_q16 = 3 * frac_q16;
		mid_side_rates_bps[0] = div32_varq(total_rate_bps, ((8 + 5) << 16) + frac_3_q16, 16 + 3);
		let mut width_q14;
		if mid_side_rates_bps[0] < min_mid_rate_bps {
			mid_side_rates_bps[0] = min_mid_rate_bps;
			mid_side_rates_bps[1] = total_rate_bps - mid_side_rates_bps[0];
			// width = 4 * (2 * side_rate - min_rate) / ((1 + 3 * frac) * min_rate)
			width_q14 = div32_varq(
				(mid_side_rates_bps[1] << 1) - min_mid_rate_bps,
				smulwb((1 << 16) + frac_3_q16, min_mid_rate_bps),
				14 + 2,
			);
			width_q14 = limit(width_q14, 0, 1 << 14);
		} else {
			mid_side_rates_bps[1] = total_rate_bps - mid_side_rates_bps[0];
			width_q14 = 1 << 14;
		}

		// Smoother.
		let smth_width_q14 = i32::from(self.smth_width_q14);
		self.smth_width_q14 = smlawb(smth_width_q14, width_q14 - smth_width_q14, smooth_coef_q16) as i16;
		let smth_width_q14 = i32::from(self.smth_width_q14);

		// At very low bitrates or for nearly amplitude panned input, code panned mono.
		let ix = &mut self.pred_ix[frame];
		let mut mid_only = false;
		let scale_down = |pred_q13: &mut [i32; 2]| {
			for pred in pred_q13 {
				*pred = smulbb(smth_width_q14, *pred) >> 14;
			}
		};
		if to_mono {
			// The last frame before a stereo to mono switch: collapse the width.
			width_q14 = 0;
			pred_q13 = [0; 2];
			quant_pred(&mut pred_q13, ix);
		} else if self.width_prev_q14 == 0
			&& (8 * total_rate_bps < 13 * min_mid_rate_bps || smulwb(frac_q16, smth_width_q14) < 819)
		{
			// Panned mono, the previous frame having zero width already.
			scale_down(&mut pred_q13);
			quant_pred(&mut pred_q13, ix);
			width_q14 = 0;
			pred_q13 = [0; 2];
			mid_side_rates_bps[0] = total_rate_bps;
			mid_side_rates_bps[1] = 0;
			mid_only = true;
		} else if self.width_prev_q14 != 0
			&& (8 * total_rate_bps < 11 * min_mid_rate_bps || smulwb(frac_q16, smth_width_q14) < 328)
		{
			// A transition to zero width.
			scale_down(&mut pred_q13);
			quant_pred(&mut pred_q13, ix);
			width_q14 = 0;
			pred_q13 = [0; 2];
		} else if smth_width_q14 > 15565 {
			// Full width.
			quant_pred(&mut pred_q13, ix);
			width_q14 = 1 << 14;
		} else {
			// Reduced width.
			scale_down(&mut pred_q13);
			quant_pred(&mut pred_q13, ix);
			width_q14 = smth_width_q14;
		}

		// Keep coding the side channel until its tapered output has been sent.
		if mid_only {
			self.silent_side_len =
				(i32::from(self.silent_side_len) + frame_length as i32 - (INTERP_LEN_MS * fs_khz) as i32) as i16;
			if i32::from(self.silent_side_len) < (LA_SHAPE_MS * fs_khz) as i32 {
				mid_only = false;
			} else {
				// Limited to avoid wrapping.
				self.silent_side_len = 10000;
			}
		} else {
			self.silent_side_len = 0;
		}
		self.mid_only_flags[frame] = mid_only;

		if !mid_only && mid_side_rates_bps[1] < 1 {
			mid_side_rates_bps[1] = 1;
			mid_side_rates_bps[0] = 1.max(total_rate_bps - mid_side_rates_bps[1]);
		}

		// Interpolate the predictors and subtract the prediction from the side channel.
		let interp_len = INTERP_LEN_MS * fs_khz;
		let pred_prev_q13 = self.pred_prev_q13.map(i32::from);
		let width_prev_q14 = i32::from(self.width_prev_q14);
		let mut pred0_q13 = -pred_prev_q13[0];
		let mut pred1_q13 = -pred_prev_q13[1];
		let mut w_q24 = width_prev_q14 << 10;
		let denom_q16 = (1 << 16) / interp_len as i32;
		let delta0_q13 = -rshift_round(smulbb(pred_q13[0] - pred_prev_q13[0], denom_q16), 16);
		let delta1_q13 = -rshift_round(smulbb(pred_q13[1] - pred_prev_q13[1], denom_q16), 16);
		let deltaw_q24 = smulwb(width_q14 - width_prev_q14, denom_q16) << 10;
		for n in 0..frame_length {
			if n < interp_len {
				pred0_q13 += delta0_q13;
				pred1_q13 += delta1_q13;
				w_q24 += deltaw_q24;
			} else if n == interp_len {
				pred0_q13 = -pred_q13[0];
				pred1_q13 = -pred_q13[1];
				w_q24 = width_q14 << 10;
			}
			let m = |i: usize| i32::from(mid[n + i]);
			// Q11.
			let sum = ((m(0) + m(2)) + (m(1) << 1)) << 9;
			// Q8.
			let sum = smlawb(smulwb(w_q24, side[n + 1].into()), sum, pred0_q13);
			let sum = smlawb(sum, m(1) << 11, pred1_q13);
			// C's `x2[n - 1]`.
			x2[n + 1] = sat16(rshift_round(sum, 8));
		}
		self.pred_prev_q13 = [pred_q13[0] as i16, pred_q13[1] as i16];
		self.width_prev_q14 = width_q14 as i16;
	}
}

/// `silk_stereo_find_predictor`: the least-squares predictor of `y` from `x` in Q13, after the
/// ratio of the smoothed residual and basis norms in Q14, updating those norms in `mid_res_amp_q0`.
fn find_predictor(x: &[i16], y: &[i16], mid_res_amp_q0: &mut [i32; 2], smooth_coef_q16: i32) -> (i32, i32) {
	let (mut nrgx, scale1) = sum_sqr_shift(x);
	let (mut nrgy, scale2) = sum_sqr_shift(y);
	let mut scale = scale1.max(scale2);
	// Make it even.
	scale += scale & 1;
	nrgy >>= scale - scale2;
	nrgx >>= scale - scale1;
	nrgx = nrgx.max(1);
	// `silk_inner_prod_aligned_scale`.
	let corr = x
		.iter()
		.zip(y)
		.fold(0i32, |sum, (&a, &b)| sum + (smulbb(a.into(), b.into()) >> scale));
	let pred_q13 = limit(div32_varq(corr, nrgx, 13), -(1 << 14), 1 << 14);
	let pred2_q10 = smulwb(pred_q13, pred_q13);

	// Faster updates for signals with large predictors.
	let smooth_coef_q16 = smooth_coef_q16.max(pred2_q10.abs());

	// Smoothed mid and residual norms.
	let scale = scale >> 1;
	mid_res_amp_q0[0] = smlawb(
		mid_res_amp_q0[0],
		(sqrt_approx(nrgx) << scale) - mid_res_amp_q0[0],
		smooth_coef_q16,
	);
	// The residual energy is nrgy - 2 * pred * corr + pred^2 * nrgx.
	nrgy -= smulwb(corr, pred_q13) << (3 + 1);
	nrgy += smulwb(nrgx, pred2_q10) << 6;
	mid_res_amp_q0[1] = smlawb(
		mid_res_amp_q0[1],
		(sqrt_approx(nrgy) << scale) - mid_res_amp_q0[1],
		smooth_coef_q16,
	);

	let ratio_q14 = limit(div32_varq(mid_res_amp_q0[1], mid_res_amp_q0[0].max(1), 14), 0, 32767);
	(ratio_q14, pred_q13)
}

/// `silk_stereo_quant_pred`: quantize both predictors in place, writing their indices, then
/// subtract the second from the first as the decoder applies them.
fn quant_pred(pred_q13: &mut [i32; 2], ix: &mut [[i8; 3]; 2]) {
	let mut quant_pred_q13 = 0;
	for (pred, ix) in pred_q13.iter_mut().zip(ix.iter_mut()) {
		// Brute-force search, stopping once the error grows.
		let mut err_min_q13 = i32::MAX;
		'search: for i in 0..STEREO_PRED_QUANT_Q13.len() - 1 {
			let low_q13 = i32::from(STEREO_PRED_QUANT_Q13[i]);
			let step_q13 = smulwb(i32::from(STEREO_PRED_QUANT_Q13[i + 1]) - low_q13, HALF_SUB_STEP_Q16);
			for j in 0..QUANT_SUB_STEPS {
				let lvl_q13 = smlabb(low_q13, step_q13, 2 * j as i32 + 1);
				let err_q13 = (*pred - lvl_q13).abs();
				if err_q13 < err_min_q13 {
					err_min_q13 = err_q13;
					quant_pred_q13 = lvl_q13;
					ix[0] = i as i8;
					ix[1] = j as i8;
				} else {
					break 'search;
				}
			}
		}
		ix[2] = ix[0] / 3;
		ix[0] -= ix[2] * 3;
		*pred = quant_pred_q13;
	}
	pred_q13[0] -= pred_q13[1];
}

/// `silk_stereo_encode_pred`.
pub(super) fn encode_pred(range: &mut range::Encoder<'_>, ix: &[[i8; 3]; 2]) {
	let joint = 5 * ix[0][2] + ix[1][2];
	debug_assert!(joint < 25);
	range.icdf(joint as usize, &STEREO_PRED_JOINT_ICDF, 8);
	for row in ix {
		debug_assert!(row[0] < 3 && (row[1] as usize) < QUANT_SUB_STEPS);
		range.icdf(row[0] as usize, &UNIFORM3_ICDF, 8);
		range.icdf(row[1] as usize, &UNIFORM5_ICDF, 8);
	}
}

/// `silk_stereo_encode_mid_only`.
pub(super) fn encode_mid_only(range: &mut range::Encoder<'_>, mid_only: bool) {
	range.icdf(mid_only.into(), &STEREO_ONLY_CODE_MID_ICDF, 8);
}
