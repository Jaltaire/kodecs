//! Noise shaping quantization, from silk/NSQ.c, NSQ_del_dec.c, NSQ.h, and
//! silk/float/wrappers_FLP.c's `silk_NSQ_wrapper_FLP`.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::{Indices, QUANT_LEVEL_ADJUST_Q10, SignalType};
use super::super::fixed::{
	add_sat32, div32_varq, inverse32_varq, limit, rand, rshift_round, sat16, smlabb, smlawb, smlawt, smulbb, smulwb,
	smulww,
};
use super::super::lpc;
use super::super::tables::{LTP_SCALES_Q14, QUANTIZATION_OFFSETS_Q10};
use super::super::{LTP_ORDER, MAX_FRAME_LENGTH, MAX_LPC_ORDER, MAX_NB_SUBFR, MAX_SUB_FRAME_LENGTH};
use super::dsp::float2int;
use super::{Config, FrameControl, MAX_DEL_DEC_STATES, MAX_SHAPE_LPC_ORDER};
use crate::kernels::Isa;

/// `NSQ_LPC_BUF_LENGTH`.
const LPC_BUF_LENGTH: usize = MAX_LPC_ORDER;
/// `DECISION_DELAY`: the most samples the delayed-decision quantizer holds back.
const DECISION_DELAY: usize = 40;
/// `HARM_SHAPE_FIR_TAPS`.
const HARM_SHAPE_FIR_TAPS: usize = 3;

/// `silk_nsq_state`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
	pub xq: [i16; 2 * MAX_FRAME_LENGTH],
	pub s_ltp_shp_q14: [i32; 2 * MAX_FRAME_LENGTH],
	pub s_lpc_q14: [i32; MAX_SUB_FRAME_LENGTH + LPC_BUF_LENGTH],
	pub s_ar2_q14: [i32; MAX_SHAPE_LPC_ORDER],
	pub s_lf_ar_shp_q14: i32,
	pub s_diff_shp_q14: i32,
	pub lag_prev: i32,
	pub s_ltp_buf_idx: usize,
	pub s_ltp_shp_buf_idx: usize,
	pub rand_seed: i32,
	pub prev_gain_q16: i32,
	pub rewhite_flag: bool,
	/// What the delayed-decision quantizer runs with.
	pub isa: Isa,
}

impl State {
	/// The all-zero state C's memset leaves.
	pub fn new() -> Self {
		Self {
			xq: [0; 2 * MAX_FRAME_LENGTH],
			s_ltp_shp_q14: [0; 2 * MAX_FRAME_LENGTH],
			s_lpc_q14: [0; MAX_SUB_FRAME_LENGTH + LPC_BUF_LENGTH],
			s_ar2_q14: [0; MAX_SHAPE_LPC_ORDER],
			s_lf_ar_shp_q14: 0,
			s_diff_shp_q14: 0,
			lag_prev: 0,
			s_ltp_buf_idx: 0,
			s_ltp_shp_buf_idx: 0,
			rand_seed: 0,
			prev_gain_q16: 0,
			rewhite_flag: false,
			isa: Isa::detect(),
		}
	}
}

/// A frame's quantization parameters in fixed point, as `silk_NSQ_wrapper_FLP` converts them.
#[derive(Clone, Copy, Debug)]
struct Params {
	signal_type: SignalType,
	pred_coef_q12: [[i16; MAX_LPC_ORDER]; 2],
	ltp_coef_q14: [i16; LTP_ORDER * MAX_NB_SUBFR],
	ar_q13: [i16; MAX_NB_SUBFR * MAX_SHAPE_LPC_ORDER],
	harm_shape_gain_q14: [i32; MAX_NB_SUBFR],
	tilt_q14: [i32; MAX_NB_SUBFR],
	/// The low-frequency AR coefficient in the high 16 bits, the MA one in the low.
	lf_shp_q14: [i32; MAX_NB_SUBFR],
	gains_q16: [i32; MAX_NB_SUBFR],
	pitch_l: [i32; MAX_NB_SUBFR],
	lambda_q10: i32,
	ltp_scale_q14: i32,
}

impl Params {
	/// Subframe `k`'s quantizer parameters, at pitch lag `lag`.
	fn subframe(&self, config: &Config, indices: &Indices, k: usize, lag: i32) -> Subframe<'_> {
		let interpolated = indices.nlsf_interp_q2 != 4;
		let harm = self.harm_shape_gain_q14[k];
		debug_assert!(harm >= 0);
		Subframe {
			start: k * config.subfr_length,
			length: config.subfr_length,
			xq_start: config.ltp_mem_length + k * config.subfr_length,
			signal_type: self.signal_type,
			a_q12: &self.pred_coef_q12[(k >> 1) | usize::from(!interpolated)][..config.predict_lpc_order],
			b_q14: &self.ltp_coef_q14[k * LTP_ORDER..(k + 1) * LTP_ORDER],
			ar_shp_q13: &self.ar_q13[k * MAX_SHAPE_LPC_ORDER..][..config.shaping_lpc_order],
			lag,
			harm_shape_fir_packed_q14: (harm >> 2) | ((harm >> 1) << 16),
			tilt_q14: self.tilt_q14[k],
			lf_shp_q14: self.lf_shp_q14[k],
			gain_q16: self.gains_q16[k],
			lambda_q10: self.lambda_q10,
			offset_q10: QUANTIZATION_OFFSETS_Q10[indices.signal_type.voiced_index()][indices.quant_offset_type].into(),
			warping_q16: config.warping_q16,
		}
	}
}

/// One subframe's quantizer parameters.
struct Subframe<'a> {
	/// The subframe's first sample in the frame.
	start: usize,
	length: usize,
	/// The subframe's first sample in [`State::xq`].
	xq_start: usize,
	signal_type: SignalType,
	/// Short-term prediction coefficients, `predictLPCOrder` of them.
	a_q12: &'a [i16],
	b_q14: &'a [i16],
	/// Noise shaping coefficients, `shapingLPCOrder` of them.
	ar_shp_q13: &'a [i16],
	lag: i32,
	harm_shape_fir_packed_q14: i32,
	tilt_q14: i32,
	lf_shp_q14: i32,
	gain_q16: i32,
	lambda_q10: i32,
	offset_q10: i32,
	warping_q16: i32,
}

/// The buffers C allocates on the stack per frame.
struct Scratch {
	/// The rewhitened LTP state in Q0.
	s_ltp: [i16; 2 * MAX_FRAME_LENGTH],
	/// The LTP state matching the scaled input.
	s_ltp_q15: [i32; 2 * MAX_FRAME_LENGTH],
	/// The subframe's input scaled by the inverse gain.
	x_sc_q10: [i32; MAX_SUB_FRAME_LENGTH],
}

impl Scratch {
	/// Zeroed buffers; C leaves them uninitialized, but reads only what it wrote.
	fn new() -> Self {
		Self {
			s_ltp: [0; 2 * MAX_FRAME_LENGTH],
			s_ltp_q15: [0; 2 * MAX_FRAME_LENGTH],
			x_sc_q10: [0; MAX_SUB_FRAME_LENGTH],
		}
	}
}

/// One value per delayed-decision path, so each step runs on every path at once.
type Lanes = [i32; MAX_DEL_DEC_STATES];

/// Lane `s` of each result is `f(s)`.
#[inline(always)]
fn lanes(f: impl FnMut(usize) -> i32) -> Lanes {
	std::array::from_fn(f)
}

/// `NSQ_del_dec_struct` for every path, path `s` in lane `s` of each field. Lanes past
/// `n_states` run as paths too, but nothing reads them.
#[derive(Clone, Debug)]
struct Paths {
	s_lpc_q14: [Lanes; MAX_SUB_FRAME_LENGTH + LPC_BUF_LENGTH],
	rand_state: [Lanes; DECISION_DELAY],
	q_q10: [Lanes; DECISION_DELAY],
	xq_q14: [Lanes; DECISION_DELAY],
	pred_q15: [Lanes; DECISION_DELAY],
	shape_q14: [Lanes; DECISION_DELAY],
	s_ar2_q14: [Lanes; MAX_SHAPE_LPC_ORDER],
	lf_ar_q14: Lanes,
	diff_q14: Lanes,
	seed: Lanes,
	seed_init: Lanes,
	rd_q10: Lanes,
}

impl Paths {
	/// The all-zero paths C's memset leaves.
	const ZERO: Self = Self {
		s_lpc_q14: [[0; MAX_DEL_DEC_STATES]; MAX_SUB_FRAME_LENGTH + LPC_BUF_LENGTH],
		rand_state: [[0; MAX_DEL_DEC_STATES]; DECISION_DELAY],
		q_q10: [[0; MAX_DEL_DEC_STATES]; DECISION_DELAY],
		xq_q14: [[0; MAX_DEL_DEC_STATES]; DECISION_DELAY],
		pred_q15: [[0; MAX_DEL_DEC_STATES]; DECISION_DELAY],
		shape_q14: [[0; MAX_DEL_DEC_STATES]; DECISION_DELAY],
		s_ar2_q14: [[0; MAX_DEL_DEC_STATES]; MAX_SHAPE_LPC_ORDER],
		lf_ar_q14: [0; MAX_DEL_DEC_STATES],
		diff_q14: [0; MAX_DEL_DEC_STATES],
		seed: [0; MAX_DEL_DEC_STATES],
		seed_init: [0; MAX_DEL_DEC_STATES],
		rd_q10: [0; MAX_DEL_DEC_STATES],
	};

	/// Replace path `dst` with path `src` from sample `i` on: C copies the struct's bytes from
	/// `sLPC_Q14[i]`, its first field, to the end.
	#[inline(always)]
	fn copy_from(&mut self, dst: usize, src: usize, i: usize) {
		#[inline(always)]
		fn copy(rows: &mut [Lanes], dst: usize, src: usize) {
			for row in rows {
				row[dst] = row[src];
			}
		}
		assert!(dst < MAX_DEL_DEC_STATES && src < MAX_DEL_DEC_STATES);
		copy(&mut self.s_lpc_q14[i..], dst, src);
		copy(&mut self.rand_state, dst, src);
		copy(&mut self.q_q10, dst, src);
		copy(&mut self.xq_q14, dst, src);
		copy(&mut self.pred_q15, dst, src);
		copy(&mut self.shape_q14, dst, src);
		copy(&mut self.s_ar2_q14, dst, src);
		for row in [
			&mut self.lf_ar_q14,
			&mut self.diff_q14,
			&mut self.seed,
			&mut self.seed_init,
			&mut self.rd_q10,
		] {
			row[dst] = row[src];
		}
	}
}

/// `NSQ_sample_struct` for every path: one candidate for each path's next sample.
#[derive(Clone, Copy, Debug, Default)]
struct Samples {
	q_q10: Lanes,
	rd_q10: Lanes,
	xq_q14: Lanes,
	lf_ar_q14: Lanes,
	diff_q14: Lanes,
	s_ltp_shp_q14: Lanes,
	lpc_exc_q14: Lanes,
}

impl Samples {
	/// Set path `dst`'s candidate to path `src`'s in `from`.
	#[inline(always)]
	fn copy_from(&mut self, dst: usize, from: &Self, src: usize) {
		self.q_q10[dst] = from.q_q10[src];
		self.rd_q10[dst] = from.rd_q10[src];
		self.xq_q14[dst] = from.xq_q14[src];
		self.lf_ar_q14[dst] = from.lf_ar_q14[src];
		self.diff_q14[dst] = from.diff_q14[src];
		self.s_ltp_shp_q14[dst] = from.s_ltp_shp_q14[src];
		self.lpc_exc_q14[dst] = from.lpc_exc_q14[src];
	}
}

/// The delayed-decision quantizer's state within a frame.
struct Decisions {
	paths: Paths,
	n_states: usize,
	delayed_gain_q10: [i32; DECISION_DELAY],
	/// The index of the newest samples in the paths' delay buffers.
	smpl_buf_idx: usize,
	decision_delay: usize,
}

/// `silk_NSQ_wrapper_FLP`: convert the float frame parameters to fixed point and quantize the
/// frame `x` (`config.frame_length` samples) into `pulses`, with the plain or
/// delayed-decision quantizer as `config.n_states_delayed_decision` and `config.warping_q16`
/// select.
pub(super) fn quantize(
	config: &Config,
	control: &FrameControl,
	indices: &mut Indices,
	nsq: &mut State,
	pulses: &mut [i8; MAX_FRAME_LENGTH],
	x: &[f32],
) {
	let nb_subfr = config.nb_subfr;
	let mut params = Params {
		signal_type: indices.signal_type,
		pred_coef_q12: [[0; MAX_LPC_ORDER]; 2],
		ltp_coef_q14: [0; LTP_ORDER * MAX_NB_SUBFR],
		ar_q13: [0; MAX_NB_SUBFR * MAX_SHAPE_LPC_ORDER],
		harm_shape_gain_q14: [0; MAX_NB_SUBFR],
		tilt_q14: [0; MAX_NB_SUBFR],
		lf_shp_q14: [0; MAX_NB_SUBFR],
		gains_q16: [0; MAX_NB_SUBFR],
		pitch_l: control.pitch_l,
		lambda_q10: 0,
		ltp_scale_q14: 0,
	};

	for i in 0..nb_subfr {
		for j in 0..config.shaping_lpc_order {
			let ix = i * MAX_SHAPE_LPC_ORDER + j;
			params.ar_q13[ix] = float2int(control.ar[ix] * 8192.0) as i16;
		}
	}
	for i in 0..nb_subfr {
		params.lf_shp_q14[i] = (float2int(control.lf_ar_shp[i] * 16384.0) << 16)
			| i32::from(float2int(control.lf_ma_shp[i] * 16384.0) as u16);
		params.tilt_q14[i] = float2int(control.tilt[i] * 16384.0);
		params.harm_shape_gain_q14[i] = float2int(control.harm_shape_gain[i] * 16384.0);
	}
	params.lambda_q10 = float2int(control.lambda * 1024.0);

	for i in 0..nb_subfr * LTP_ORDER {
		params.ltp_coef_q14[i] = float2int(control.ltp_coef[i] * 16384.0) as i16;
	}
	for (q12, coef) in params.pred_coef_q12.iter_mut().zip(&control.pred_coef) {
		for i in 0..config.predict_lpc_order {
			q12[i] = float2int(coef[i] * 4096.0) as i16;
		}
	}
	for i in 0..nb_subfr {
		params.gains_q16[i] = float2int(control.gains[i] * 65536.0);
		debug_assert!(params.gains_q16[i] > 0);
	}
	if indices.signal_type == SignalType::Voiced {
		params.ltp_scale_q14 = LTP_SCALES_Q14[indices.ltp_scale].into();
	}

	let mut x16 = [0i16; MAX_FRAME_LENGTH];
	for (x16, &x) in x16.iter_mut().zip(&x[..config.frame_length]) {
		*x16 = float2int(x) as i16;
	}

	if config.n_states_delayed_decision > 1 || config.warping_q16 > 0 {
		nsq.isa.run(del_dec_kernel(config, nsq, indices, &x16, pulses, &params));
	} else {
		quantize_plain(config, nsq, indices, &x16, pulses, &params);
	}
}

/// `silk_NSQ_c`: quantize the frame `x16` one sample at a time.
fn quantize_plain(
	config: &Config,
	nsq: &mut State,
	indices: &Indices,
	x16: &[i16; MAX_FRAME_LENGTH],
	pulses: &mut [i8; MAX_FRAME_LENGTH],
	params: &Params,
) {
	let ltp_mem = config.ltp_mem_length;
	let subfr_length = config.subfr_length;
	let order = config.predict_lpc_order;
	let mut scratch = Scratch::new();

	nsq.rand_seed = indices.seed.into();
	// Unvoiced subframes keep the previous lag.
	let mut lag = nsq.lag_prev;
	debug_assert!(nsq.prev_gain_q16 != 0);
	let interpolated = indices.nlsf_interp_q2 != 4;

	nsq.s_ltp_shp_buf_idx = ltp_mem;
	nsq.s_ltp_buf_idx = ltp_mem;
	for k in 0..config.nb_subfr {
		nsq.rewhite_flag = false;
		if indices.signal_type == SignalType::Voiced {
			lag = params.pitch_l[k];
			if k & (3 - (usize::from(interpolated) << 1)) == 0 {
				// Rewhiten the history with the new coefficients.
				let a_q12 = params.subframe(config, indices, k, lag).a_q12;
				let start = ltp_mem - lag as usize - order - LTP_ORDER / 2;
				lpc::analysis_filter(
					&mut scratch.s_ltp[start..ltp_mem],
					&nsq.xq[start + k * subfr_length..k * subfr_length + ltp_mem],
					a_q12,
				);
				nsq.rewhite_flag = true;
				nsq.s_ltp_buf_idx = ltp_mem;
			}
		}

		let x16 = &x16[k * subfr_length..(k + 1) * subfr_length];
		scale_states(config, nsq, None, params, k, x16, &mut scratch);
		let subframe = params.subframe(config, indices, k, lag);
		noise_shape_quantizer(nsq, &subframe, &mut scratch, pulses);
	}

	nsq.lag_prev = params.pitch_l[config.nb_subfr - 1];

	// Keep the quantized and shaping signals as the next frame's history.
	let frame_length = config.frame_length;
	nsq.xq.copy_within(frame_length..frame_length + ltp_mem, 0);
	nsq.s_ltp_shp_q14.copy_within(frame_length..frame_length + ltp_mem, 0);
}

/// `silk_noise_shape_quantizer`: quantize one subframe of `scratch.x_sc_q10`.
fn noise_shape_quantizer(
	nsq: &mut State,
	sub: &Subframe<'_>,
	scratch: &mut Scratch,
	pulses: &mut [i8; MAX_FRAME_LENGTH],
) {
	let length = sub.length;
	let lag = sub.lag;
	let gain_q10 = sub.gain_q16 >> 6;

	for i in 0..length {
		let x_sc_q10 = scratch.x_sc_q10[i];
		nsq.rand_seed = rand(nsq.rand_seed);

		let lpc_pred_q10 = short_prediction(&nsq.s_lpc_q14[..LPC_BUF_LENGTH + i], sub.a_q12);

		let ltp_pred_q13 = if sub.signal_type == SignalType::Voiced {
			let pred_lag = nsq.s_ltp_buf_idx - lag as usize + LTP_ORDER / 2;
			// Starting at 2 avoids a bias, as silk_SMLAWB rounds toward minus infinity.
			let mut pred = 2;
			for (j, &b) in sub.b_q14.iter().enumerate() {
				pred = smlawb(pred, scratch.s_ltp_q15[pred_lag - j], b.into());
			}
			pred
		} else {
			0
		};

		debug_assert!(sub.ar_shp_q13.len().is_multiple_of(2));
		let mut n_ar_q12 = feedback_loop(nsq.s_diff_shp_q14, &mut nsq.s_ar2_q14, sub.ar_shp_q13);
		n_ar_q12 = smlawb(n_ar_q12, nsq.s_lf_ar_shp_q14, sub.tilt_q14);

		let mut n_lf_q12 = smulwb(nsq.s_ltp_shp_q14[nsq.s_ltp_shp_buf_idx - 1], sub.lf_shp_q14);
		n_lf_q12 = smlawt(n_lf_q12, nsq.s_lf_ar_shp_q14, sub.lf_shp_q14);

		debug_assert!(lag > 0 || sub.signal_type != SignalType::Voiced);

		// Combine the prediction and noise shaping signals.
		let mut tmp1 = (lpc_pred_q10 << 2).wrapping_sub(n_ar_q12);
		tmp1 = tmp1.wrapping_sub(n_lf_q12);
		if lag > 0 {
			// Symmetric, packed FIR coefficients.
			let shp_lag = nsq.s_ltp_shp_buf_idx - lag as usize + HARM_SHAPE_FIR_TAPS / 2;
			let shp = &nsq.s_ltp_shp_q14;
			let mut n_ltp_q13 = smulwb(add_sat32(shp[shp_lag], shp[shp_lag - 2]), sub.harm_shape_fir_packed_q14);
			n_ltp_q13 = smlawt(n_ltp_q13, shp[shp_lag - 1], sub.harm_shape_fir_packed_q14);
			n_ltp_q13 <<= 1;

			let tmp2 = ltp_pred_q13 - n_ltp_q13;
			tmp1 = tmp2.wrapping_add(tmp1 << 1);
			tmp1 = rshift_round(tmp1, 3);
		} else {
			tmp1 = rshift_round(tmp1, 2);
		}

		let mut r_q10 = x_sc_q10 - tmp1;
		if nsq.rand_seed < 0 {
			r_q10 = -r_q10;
		}
		r_q10 = limit(r_q10, -(31 << 10), 30 << 10);

		let [(mut q1_q10, rd1_q20), (q2_q10, rd2_q20)] = candidates(r_q10, sub.offset_q10, sub.lambda_q10);
		if rd2_q20 < rd1_q20 {
			q1_q10 = q2_q10;
		}
		let pulse = rshift_round(q1_q10, 10) as i8;
		pulses[sub.start + i] = pulse;

		let mut exc_q14 = q1_q10 << 4;
		if nsq.rand_seed < 0 {
			exc_q14 = -exc_q14;
		}

		let lpc_exc_q14 = exc_q14 + (ltp_pred_q13 << 1);
		let xq_q14 = lpc_exc_q14.wrapping_add(lpc_pred_q10 << 4);

		nsq.xq[sub.xq_start + i] = sat16(rshift_round(smulww(xq_q14, gain_q10), 8));

		nsq.s_lpc_q14[LPC_BUF_LENGTH + i] = xq_q14;
		nsq.s_diff_shp_q14 = xq_q14.wrapping_sub(x_sc_q10 << 4);
		let s_lf_ar_shp_q14 = nsq.s_diff_shp_q14.wrapping_sub(n_ar_q12 << 2);
		nsq.s_lf_ar_shp_q14 = s_lf_ar_shp_q14;

		nsq.s_ltp_shp_q14[nsq.s_ltp_shp_buf_idx] = s_lf_ar_shp_q14.wrapping_sub(n_lf_q12 << 2);
		scratch.s_ltp_q15[nsq.s_ltp_buf_idx] = lpc_exc_q14 << 1;
		nsq.s_ltp_shp_buf_idx += 1;
		nsq.s_ltp_buf_idx += 1;

		// Make the dither depend on the quantized signal.
		nsq.rand_seed = nsq.rand_seed.wrapping_add(pulse.into());
	}

	nsq.s_lpc_q14.copy_within(length..length + LPC_BUF_LENGTH, 0);
}

/// [`quantize_del_dec`] as a kernel for [`Isa::run`].
fn del_dec_kernel<'a>(
	config: &'a Config,
	nsq: &'a mut State,
	indices: &'a mut Indices,
	x16: &'a [i16; MAX_FRAME_LENGTH],
	pulses: &'a mut [i8; MAX_FRAME_LENGTH],
	params: &'a Params,
) -> impl FnOnce() + 'a {
	#[inline(always)]
	move || quantize_del_dec(config, nsq, indices, x16, pulses, params)
}

/// `silk_NSQ_del_dec_c`: quantize the frame `x16`, keeping `config.n_states_delayed_decision`
/// candidate paths and deciding each sample up to `DECISION_DELAY` samples later.
///
/// A kernel: it and what it calls inline into [`Isa::run`], which vectorizes them across paths.
#[inline(always)]
fn quantize_del_dec(
	config: &Config,
	nsq: &mut State,
	indices: &mut Indices,
	x16: &[i16; MAX_FRAME_LENGTH],
	pulses: &mut [i8; MAX_FRAME_LENGTH],
	params: &Params,
) {
	let ltp_mem = config.ltp_mem_length;
	let subfr_length = config.subfr_length;
	let order = config.predict_lpc_order;
	let n_states = config.n_states_delayed_decision;
	let mut scratch = Scratch::new();

	// Unvoiced subframes keep the previous lag.
	let mut lag = nsq.lag_prev;
	debug_assert!(nsq.prev_gain_q16 != 0);

	// Every lane starts as C starts a path, so the unread ones run like the rest.
	let mut paths = Paths::ZERO;
	for k in 0..MAX_DEL_DEC_STATES {
		paths.seed[k] = (k as i32 + i32::from(indices.seed)) & 3;
		paths.seed_init[k] = paths.seed[k];
		paths.lf_ar_q14[k] = nsq.s_lf_ar_shp_q14;
		paths.diff_q14[k] = nsq.s_diff_shp_q14;
		paths.shape_q14[0][k] = nsq.s_ltp_shp_q14[ltp_mem - 1];
	}
	for (row, &s) in paths.s_lpc_q14.iter_mut().zip(&nsq.s_lpc_q14[..LPC_BUF_LENGTH]) {
		*row = [s; MAX_DEL_DEC_STATES];
	}
	for (row, &s) in paths.s_ar2_q14.iter_mut().zip(&nsq.s_ar2_q14) {
		*row = [s; MAX_DEL_DEC_STATES];
	}

	let mut decision_delay = DECISION_DELAY.min(subfr_length) as i32;
	// Voiced frames keep the decision delay below the pitch lag.
	if indices.signal_type == SignalType::Voiced {
		for &pitch in &params.pitch_l[..config.nb_subfr] {
			decision_delay = decision_delay.min(pitch - LTP_ORDER as i32 / 2 - 1);
		}
	} else if lag > 0 {
		decision_delay = decision_delay.min(lag - LTP_ORDER as i32 / 2 - 1);
	}
	let decision_delay = usize::try_from(decision_delay).expect("pitch lags exceed the LTP order");

	let interpolated = indices.nlsf_interp_q2 != 4;
	let mut decisions = Decisions {
		paths,
		n_states,
		delayed_gain_q10: [0; DECISION_DELAY],
		smpl_buf_idx: 0,
		decision_delay,
	};

	nsq.s_ltp_shp_buf_idx = ltp_mem;
	nsq.s_ltp_buf_idx = ltp_mem;
	let mut subfr = 0;
	for k in 0..config.nb_subfr {
		nsq.rewhite_flag = false;
		if indices.signal_type == SignalType::Voiced {
			lag = params.pitch_l[k];
			if k & (3 - (usize::from(interpolated) << 1)) == 0 {
				if k == 2 {
					// Reset the delayed decisions: commit the best path's pending samples.
					let paths = &mut decisions.paths;
					let winner = best_path(&paths.rd_q10[..n_states]);
					for (i, rd_q10) in paths.rd_q10[..n_states].iter_mut().enumerate() {
						if i != winner {
							*rd_q10 += i32::MAX >> 4;
							debug_assert!(*rd_q10 >= 0);
						}
					}

					let mut last_smple_idx = decisions.smpl_buf_idx + decision_delay;
					for i in 0..decision_delay {
						last_smple_idx = (last_smple_idx + DECISION_DELAY - 1) % DECISION_DELAY;
						let out = k * subfr_length + i - decision_delay;
						pulses[out] = rshift_round(paths.q_q10[last_smple_idx][winner], 10) as i8;
						nsq.xq[ltp_mem + out] = sat16(rshift_round(
							smulww(paths.xq_q14[last_smple_idx][winner], params.gains_q16[1]),
							14,
						));
						nsq.s_ltp_shp_q14[nsq.s_ltp_shp_buf_idx - decision_delay + i] =
							paths.shape_q14[last_smple_idx][winner];
					}

					subfr = 0;
				}

				// Rewhiten the history with the new coefficients.
				let a_q12 = params.subframe(config, indices, k, lag).a_q12;
				let start = ltp_mem - lag as usize - order - LTP_ORDER / 2;
				lpc::analysis_filter(
					&mut scratch.s_ltp[start..ltp_mem],
					&nsq.xq[start + k * subfr_length..k * subfr_length + ltp_mem],
					a_q12,
				);
				nsq.s_ltp_buf_idx = ltp_mem;
				nsq.rewhite_flag = true;
			}
		}

		let x16 = &x16[k * subfr_length..(k + 1) * subfr_length];
		scale_states(config, nsq, Some(&mut decisions), params, k, x16, &mut scratch);
		let subframe = params.subframe(config, indices, k, lag);
		noise_shape_quantizer_del_dec(nsq, &mut decisions, &subframe, &mut scratch, pulses, subfr);
		subfr += 1;
	}

	// Commit the best path's pending samples.
	let paths = &decisions.paths;
	let winner = best_path(&paths.rd_q10[..n_states]);
	indices.seed = paths.seed_init[winner] as i8;
	let frame_length = config.frame_length;
	let mut last_smple_idx = decisions.smpl_buf_idx + decision_delay;
	let gain_q10 = params.gains_q16[config.nb_subfr - 1] >> 6;
	for i in 0..decision_delay {
		last_smple_idx = (last_smple_idx + DECISION_DELAY - 1) % DECISION_DELAY;
		let out = frame_length + i - decision_delay;
		pulses[out] = rshift_round(paths.q_q10[last_smple_idx][winner], 10) as i8;
		nsq.xq[ltp_mem + out] = sat16(rshift_round(smulww(paths.xq_q14[last_smple_idx][winner], gain_q10), 8));
		nsq.s_ltp_shp_q14[nsq.s_ltp_shp_buf_idx - decision_delay + i] = paths.shape_q14[last_smple_idx][winner];
	}
	for (s, row) in nsq.s_lpc_q14[..LPC_BUF_LENGTH]
		.iter_mut()
		.zip(&paths.s_lpc_q14[subfr_length..])
	{
		*s = row[winner];
	}
	for (s, row) in nsq.s_ar2_q14.iter_mut().zip(&paths.s_ar2_q14) {
		*s = row[winner];
	}

	nsq.s_lf_ar_shp_q14 = paths.lf_ar_q14[winner];
	nsq.s_diff_shp_q14 = paths.diff_q14[winner];
	nsq.lag_prev = params.pitch_l[config.nb_subfr - 1];

	// Keep the quantized and shaping signals as the next frame's history.
	nsq.xq.copy_within(frame_length..frame_length + ltp_mem, 0);
	nsq.s_ltp_shp_q14.copy_within(frame_length..frame_length + ltp_mem, 0);
}

/// The first path with the lowest rate-distortion cost.
#[inline(always)]
fn best_path(rd_q10: &[i32]) -> usize {
	let mut best = 0;
	for (i, &rd) in rd_q10.iter().enumerate().skip(1) {
		if rd < rd_q10[best] {
			best = i;
		}
	}
	best
}

/// `silk_noise_shape_quantizer_del_dec`: quantize one subframe of `scratch.x_sc_q10`, extending
/// each path by its best and second best candidates and keeping the best of those.
#[inline(always)]
fn noise_shape_quantizer_del_dec(
	nsq: &mut State,
	decisions: &mut Decisions,
	sub: &Subframe<'_>,
	scratch: &mut Scratch,
	pulses: &mut [i8; MAX_FRAME_LENGTH],
	subfr: usize,
) {
	let length = sub.length;
	let lag = sub.lag;
	let gain_q10 = sub.gain_q16 >> 6;
	let warping_q16 = sub.warping_q16;
	let ar_shp_q13 = sub.ar_shp_q13;
	let shaping_order = ar_shp_q13.len();
	debug_assert!(shaping_order.is_multiple_of(2));
	let decision_delay = decisions.decision_delay;
	let n_states = decisions.n_states;
	let paths = &mut decisions.paths;

	for i in 0..length {
		let x_q10 = scratch.x_sc_q10[i];

		// Calculations common to all paths.
		let ltp_pred_q14 = if sub.signal_type == SignalType::Voiced {
			let pred_lag = nsq.s_ltp_buf_idx - lag as usize + LTP_ORDER / 2;
			// Starting at 2 avoids a bias, as silk_SMLAWB rounds toward minus infinity.
			let mut pred = 2;
			for (j, &b) in sub.b_q14.iter().enumerate() {
				pred = smlawb(pred, scratch.s_ltp_q15[pred_lag - j], b.into());
			}
			pred << 1
		} else {
			0
		};

		let n_ltp_q14 = if lag > 0 {
			// Symmetric, packed FIR coefficients.
			let shp_lag = nsq.s_ltp_shp_buf_idx - lag as usize + HARM_SHAPE_FIR_TAPS / 2;
			let shp = &nsq.s_ltp_shp_q14;
			let mut n_ltp_q14 = smulwb(add_sat32(shp[shp_lag], shp[shp_lag - 2]), sub.harm_shape_fir_packed_q14);
			n_ltp_q14 = smlawt(n_ltp_q14, shp[shp_lag - 1], sub.harm_shape_fir_packed_q14);
			ltp_pred_q14 - (n_ltp_q14 << 2)
		} else {
			0
		};

		// Every path at once from here, each in its own lane.
		paths.seed = paths.seed.map(rand);
		let lpc_pred_q14 = short_prediction_lanes(&paths.s_lpc_q14[..LPC_BUF_LENGTH + i], sub.a_q12).map(|p| p << 4);

		// Noise shape feedback through the warped filter: a lowpass, then allpass sections.
		let ar2 = &mut paths.s_ar2_q14;
		let mut tmp2 = lanes(|s| smlawb(paths.diff_q14[s], ar2[0][s], warping_q16));
		let mut tmp1 = lanes(|s| smlawb(ar2[0][s], ar2[1][s].wrapping_sub(tmp2[s]), warping_q16));
		ar2[0] = tmp2;
		let half_order = (shaping_order >> 1) as i32;
		let mut n_ar_q14 = lanes(|s| smlawb(half_order, tmp2[s], ar_shp_q13[0].into()));
		for j in (2..shaping_order).step_by(2) {
			tmp2 = lanes(|s| smlawb(ar2[j - 1][s], ar2[j][s].wrapping_sub(tmp1[s]), warping_q16));
			ar2[j - 1] = tmp1;
			n_ar_q14 = lanes(|s| smlawb(n_ar_q14[s], tmp1[s], ar_shp_q13[j - 1].into()));
			tmp1 = lanes(|s| smlawb(ar2[j][s], ar2[j + 1][s].wrapping_sub(tmp2[s]), warping_q16));
			ar2[j] = tmp2;
			n_ar_q14 = lanes(|s| smlawb(n_ar_q14[s], tmp2[s], ar_shp_q13[j].into()));
		}
		ar2[shaping_order - 1] = tmp1;
		n_ar_q14 = lanes(|s| smlawb(n_ar_q14[s], tmp1[s], ar_shp_q13[shaping_order - 1].into()));
		let n_ar_q14 = lanes(|s| smlawb(n_ar_q14[s] << 1, paths.lf_ar_q14[s], sub.tilt_q14) << 2);

		let shape_q14 = &paths.shape_q14[decisions.smpl_buf_idx];
		let n_lf_q14 = lanes(|s| {
			let n_lf_q14 = smulwb(shape_q14[s], sub.lf_shp_q14);
			smlawt(n_lf_q14, paths.lf_ar_q14[s], sub.lf_shp_q14) << 2
		});

		let mut best = Samples::default();
		let mut second = Samples::default();
		for s in 0..MAX_DEL_DEC_STATES {
			// The input minus the predictions plus the noise feedback.
			let tmp1 = add_sat32(n_ar_q14[s], n_lf_q14[s]);
			let tmp2 = n_ltp_q14.wrapping_add(lpc_pred_q14[s]);
			let tmp1 = rshift_round(tmp2.saturating_sub(tmp1), 4);

			let negate = paths.seed[s] < 0;
			let mut r_q10 = x_q10 - tmp1;
			if negate {
				r_q10 = -r_q10;
			}
			r_q10 = limit(r_q10, -(31 << 10), 30 << 10);

			let [(q1_q10, rd1_q20), (q2_q10, rd2_q20)] = candidates(r_q10, sub.offset_q10, sub.lambda_q10);
			let rd1_q10 = rd1_q20 >> 10;
			let rd2_q10 = rd2_q20 >> 10;
			let ranked = if rd1_q10 < rd2_q10 {
				[(q1_q10, rd1_q10), (q2_q10, rd2_q10)]
			} else {
				[(q2_q10, rd2_q10), (q1_q10, rd1_q10)]
			};

			for (candidate, (q_q10, rd_q10)) in [&mut best, &mut second].into_iter().zip(ranked) {
				candidate.rd_q10[s] = paths.rd_q10[s] + rd_q10;
				candidate.q_q10[s] = q_q10;

				let mut exc_q14 = q_q10 << 4;
				if negate {
					exc_q14 = -exc_q14;
				}

				let lpc_exc_q14 = exc_q14 + ltp_pred_q14;
				let xq_q14 = lpc_exc_q14.wrapping_add(lpc_pred_q14[s]);

				let diff_q14 = xq_q14.wrapping_sub(x_q10 << 4);
				let s_lf_ar_shp_q14 = diff_q14.wrapping_sub(n_ar_q14[s]);
				candidate.diff_q14[s] = diff_q14;
				candidate.s_ltp_shp_q14[s] = s_lf_ar_shp_q14.saturating_sub(n_lf_q14[s]);
				candidate.lf_ar_q14[s] = s_lf_ar_shp_q14;
				candidate.lpc_exc_q14[s] = lpc_exc_q14;
				candidate.xq_q14[s] = xq_q14;
			}
		}

		decisions.smpl_buf_idx = (decisions.smpl_buf_idx + DECISION_DELAY - 1) % DECISION_DELAY;
		let smpl_buf_idx = decisions.smpl_buf_idx;
		let last_smple_idx = (smpl_buf_idx + decision_delay) % DECISION_DELAY;

		let winner = best_path(&best.rd_q10[..n_states]);

		// Penalize paths whose decision at the committed sample differs from the winner's.
		let rand_state = &paths.rand_state[last_smple_idx];
		for s in 0..n_states {
			if rand_state[s] != rand_state[winner] {
				best.rd_q10[s] += i32::MAX >> 4;
				second.rd_q10[s] += i32::MAX >> 4;
				debug_assert!(best.rd_q10[s] >= 0);
			}
		}

		// Find the worst best candidate and the best second candidate.
		let mut rd_max_ind = 0;
		let mut rd_min_ind = 0;
		for s in 1..n_states {
			if best.rd_q10[s] > best.rd_q10[rd_max_ind] {
				rd_max_ind = s;
			}
			if second.rd_q10[s] < second.rd_q10[rd_min_ind] {
				rd_min_ind = s;
			}
		}

		// Replace the worst path if a second candidate beats it.
		if second.rd_q10[rd_min_ind] < best.rd_q10[rd_max_ind] {
			paths.copy_from(rd_max_ind, rd_min_ind, i);
			best.copy_from(rd_max_ind, &second, rd_min_ind);
		}

		// Commit the winner's oldest pending sample.
		if subfr > 0 || i >= decision_delay {
			let out = sub.start + i - decision_delay;
			pulses[out] = rshift_round(paths.q_q10[last_smple_idx][winner], 10) as i8;
			nsq.xq[sub.xq_start + i - decision_delay] = sat16(rshift_round(
				smulww(
					paths.xq_q14[last_smple_idx][winner],
					decisions.delayed_gain_q10[last_smple_idx],
				),
				8,
			));
			nsq.s_ltp_shp_q14[nsq.s_ltp_shp_buf_idx - decision_delay] = paths.shape_q14[last_smple_idx][winner];
			scratch.s_ltp_q15[nsq.s_ltp_buf_idx - decision_delay] = paths.pred_q15[last_smple_idx][winner];
		}
		nsq.s_ltp_shp_buf_idx += 1;
		nsq.s_ltp_buf_idx += 1;

		paths.lf_ar_q14 = best.lf_ar_q14;
		paths.diff_q14 = best.diff_q14;
		paths.s_lpc_q14[LPC_BUF_LENGTH + i] = best.xq_q14;
		paths.xq_q14[smpl_buf_idx] = best.xq_q14;
		paths.q_q10[smpl_buf_idx] = best.q_q10;
		paths.pred_q15[smpl_buf_idx] = best.lpc_exc_q14.map(|exc| exc << 1);
		paths.shape_q14[smpl_buf_idx] = best.s_ltp_shp_q14;
		paths.seed = lanes(|s| paths.seed[s].wrapping_add(rshift_round(best.q_q10[s], 10)));
		paths.rand_state[smpl_buf_idx] = paths.seed;
		paths.rd_q10 = best.rd_q10;
		decisions.delayed_gain_q10[smpl_buf_idx] = gain_q10;
	}

	paths.s_lpc_q14.copy_within(length..length + LPC_BUF_LENGTH, 0);
}

/// `silk_nsq_scale_states`, or with `decisions`, `silk_nsq_del_dec_scale_states`: scale the
/// input by subframe `subfr`'s inverse gain, and the states by the change in gain.
#[inline(always)]
fn scale_states(
	config: &Config,
	nsq: &mut State,
	decisions: Option<&mut Decisions>,
	params: &Params,
	subfr: usize,
	x16: &[i16],
	scratch: &mut Scratch,
) {
	let lag = params.pitch_l[subfr];
	let gain_q16 = params.gains_q16[subfr];
	let mut inv_gain_q31 = inverse32_varq(gain_q16.max(1), 47);
	debug_assert!(inv_gain_q31 != 0);

	let inv_gain_q26 = rshift_round(inv_gain_q31, 5);
	for (x_sc, &x) in scratch.x_sc_q10.iter_mut().zip(x16) {
		*x_sc = smulww(x.into(), inv_gain_q26);
	}

	// The rewhitened LTP state is unscaled.
	if nsq.rewhite_flag {
		if subfr == 0 {
			// Scale the LTP down to reduce the dependency between packets.
			inv_gain_q31 = smulwb(inv_gain_q31, params.ltp_scale_q14) << 2;
		}
		for i in nsq.s_ltp_buf_idx - lag as usize - LTP_ORDER / 2..nsq.s_ltp_buf_idx {
			scratch.s_ltp_q15[i] = smulwb(inv_gain_q31, scratch.s_ltp[i].into());
		}
	}

	if gain_q16 == nsq.prev_gain_q16 {
		return;
	}
	let gain_adj_q16 = div32_varq(nsq.prev_gain_q16, gain_q16, 16);

	let buf_idx = nsq.s_ltp_shp_buf_idx;
	for s in &mut nsq.s_ltp_shp_q14[buf_idx - config.ltp_mem_length..buf_idx] {
		*s = smulww(gain_adj_q16, *s);
	}

	// The delayed-decision paths still hold their newest LTP state.
	let pending = decisions.as_ref().map_or(0, |decisions| decisions.decision_delay);
	if params.signal_type == SignalType::Voiced && !nsq.rewhite_flag {
		for s in &mut scratch.s_ltp_q15[nsq.s_ltp_buf_idx - lag as usize - LTP_ORDER / 2..nsq.s_ltp_buf_idx - pending] {
			*s = smulww(gain_adj_q16, *s);
		}
	}

	match decisions {
		None => {
			nsq.s_lf_ar_shp_q14 = smulww(gain_adj_q16, nsq.s_lf_ar_shp_q14);
			nsq.s_diff_shp_q14 = smulww(gain_adj_q16, nsq.s_diff_shp_q14);
			for s in nsq.s_lpc_q14[..LPC_BUF_LENGTH].iter_mut().chain(&mut nsq.s_ar2_q14) {
				*s = smulww(gain_adj_q16, *s);
			}
		}
		Some(decisions) => {
			let paths = &mut decisions.paths;
			let rows = paths.s_lpc_q14[..LPC_BUF_LENGTH]
				.iter_mut()
				.chain(&mut paths.s_ar2_q14)
				.chain(&mut paths.pred_q15)
				.chain(&mut paths.shape_q14)
				.chain([&mut paths.lf_ar_q14, &mut paths.diff_q14]);
			for row in rows {
				*row = row.map(|s| smulww(gain_adj_q16, s));
			}
		}
	}

	nsq.prev_gain_q16 = gain_q16;
}

/// The two quantization levels around the residual `r_q10`, with their rate-distortion costs
/// in Q20, as both quantizers compute them.
#[inline(always)]
fn candidates(r_q10: i32, offset_q10: i32, lambda_q10: i32) -> [(i32, i32); 2] {
	let mut q1_q10 = r_q10 - offset_q10;
	let mut q1_q0 = q1_q10 >> 10;
	if lambda_q10 > 2048 {
		// For aggressive rate-distortion optimization, the bias exceeds one pulse.
		let rdo_offset = lambda_q10 / 2 - 512;
		q1_q0 = if q1_q10 > rdo_offset {
			(q1_q10 - rdo_offset) >> 10
		} else if q1_q10 < -rdo_offset {
			(q1_q10 + rdo_offset) >> 10
		} else if q1_q10 < 0 {
			-1
		} else {
			0
		};
	}
	let (q2_q10, mut rd1_q20, mut rd2_q20);
	if q1_q0 > 0 {
		q1_q10 = (q1_q0 << 10) - QUANT_LEVEL_ADJUST_Q10;
		q1_q10 += offset_q10;
		q2_q10 = q1_q10 + 1024;
		rd1_q20 = smulbb(q1_q10, lambda_q10);
		rd2_q20 = smulbb(q2_q10, lambda_q10);
	} else if q1_q0 == 0 {
		q1_q10 = offset_q10;
		q2_q10 = q1_q10 + 1024 - QUANT_LEVEL_ADJUST_Q10;
		rd1_q20 = smulbb(q1_q10, lambda_q10);
		rd2_q20 = smulbb(q2_q10, lambda_q10);
	} else if q1_q0 == -1 {
		q2_q10 = offset_q10;
		q1_q10 = q2_q10 - (1024 - QUANT_LEVEL_ADJUST_Q10);
		rd1_q20 = smulbb(-q1_q10, lambda_q10);
		rd2_q20 = smulbb(q2_q10, lambda_q10);
	} else {
		q1_q10 = (q1_q0 << 10) + QUANT_LEVEL_ADJUST_Q10;
		q1_q10 += offset_q10;
		q2_q10 = q1_q10 + 1024;
		rd1_q20 = smulbb(-q1_q10, lambda_q10);
		rd2_q20 = smulbb(-q2_q10, lambda_q10);
	}
	let rr_q10 = r_q10 - q1_q10;
	rd1_q20 = smlabb(rd1_q20, rr_q10, rr_q10);
	let rr_q10 = r_q10 - q2_q10;
	rd2_q20 = smlabb(rd2_q20, rr_q10, rr_q10);
	[(q1_q10, rd1_q20), (q2_q10, rd2_q20)]
}

/// `silk_noise_shape_quantizer_short_prediction_c`: the short-term prediction in Q10 from the
/// history ending at `buf`'s last sample.
fn short_prediction(buf: &[i32], coef: &[i16]) -> i32 {
	debug_assert!(coef.len() == 10 || coef.len() == 16);
	// Starting at half the order avoids a bias, as silk_SMLAWB rounds toward minus infinity.
	let mut out = (coef.len() >> 1) as i32;
	for (&s, &a) in buf.iter().rev().zip(coef) {
		out = smlawb(out, s, a.into());
	}
	out
}

/// [`short_prediction`] for every path's history at once.
#[inline(always)]
fn short_prediction_lanes(buf: &[Lanes], coef: &[i16]) -> Lanes {
	debug_assert!(coef.len() == 10 || coef.len() == 16);
	let mut out = [(coef.len() >> 1) as i32; MAX_DEL_DEC_STATES];
	for (s, &a) in buf.iter().rev().zip(coef) {
		out = lanes(|l| smlawb(out[l], s[l], a.into()));
	}
	out
}

/// `silk_NSQ_noise_shape_feedback_loop_c`: the noise shaping AR filter's output in Q12,
/// shifting `diff_q14` into its state `data1`.
fn feedback_loop(diff_q14: i32, data1: &mut [i32], coef: &[i16]) -> i32 {
	let order = coef.len();
	let mut tmp2 = diff_q14;
	let mut tmp1 = data1[0];
	data1[0] = tmp2;

	let mut out = (order >> 1) as i32;
	out = smlawb(out, tmp2, coef[0].into());
	for j in (2..order).step_by(2) {
		tmp2 = data1[j - 1];
		data1[j - 1] = tmp1;
		out = smlawb(out, tmp1, coef[j - 1].into());
		tmp1 = data1[j];
		data1[j] = tmp2;
		out = smlawb(out, tmp2, coef[j].into());
	}
	data1[order - 1] = tmp1;
	out = smlawb(out, tmp1, coef[order - 1].into());
	// Q11 to Q12.
	out << 1
}

/// Plausible quantizer inputs, for the tests and the kernel benchmark.
#[cfg(any(test, feature = "internals"))]
pub(super) mod fixture {
	use super::super::super::channel::{Indices, SignalType};
	use super::super::super::{LTP_ORDER, Rate};
	use super::super::{Config, FrameControl, MAX_SHAPE_LPC_ORDER};
	use super::State;

	/// A xorshift generator from a seed, so the parameters are reproducible.
	pub(in super::super) struct Rng(pub(in super::super) u32);

	impl Rng {
		/// The next 32 random bits.
		pub(in super::super) fn next(&mut self) -> u32 {
			self.0 ^= self.0 << 13;
			self.0 ^= self.0 >> 17;
			self.0 ^= self.0 << 5;
			self.0
		}

		/// Uniform in `low..=high`.
		pub(in super::super) fn int(&mut self, low: i32, high: i32) -> i32 {
			low + (self.next() % (high - low + 1) as u32) as i32
		}

		/// Uniform in `low..high`.
		pub(in super::super) fn float(&mut self, low: f32, high: f32) -> f32 {
			low + (high - low) * (self.next() >> 8) as f32 / (1 << 24) as f32
		}
	}

	pub(in super::super) fn config(
		rate: Rate,
		nb_subfr: usize,
		n_states: usize,
		warping: bool,
		shaping_order: usize,
	) -> Config {
		let fs_khz = rate.khz();
		Config {
			fs_khz,
			nb_subfr,
			subfr_length: 5 * fs_khz,
			frame_length: 5 * fs_khz * nb_subfr,
			ltp_mem_length: 20 * fs_khz,
			predict_lpc_order: if fs_khz == 16 { 16 } else { 10 },
			shaping_lpc_order: shaping_order,
			n_states_delayed_decision: n_states,
			// `WARPING_MULTIPLIER_Q16` per kHz, as the encoder sets it.
			warping_q16: if warping { fs_khz as i32 * 983 } else { 0 },
			..Config::default()
		}
	}

	/// A new quantizer state, as `silk_init_encoder` leaves it.
	pub(in super::super) fn state() -> State {
		let mut nsq = State::new();
		nsq.prev_gain_q16 = 65536;
		nsq
	}

	/// Random but plausible frame parameters.
	pub(in super::super) fn frame(rng: &mut Rng, config: &Config, signal_type: SignalType) -> (FrameControl, Indices) {
		let fs = config.fs_khz as i32;
		let order = config.predict_lpc_order;
		let mut control = FrameControl::new();
		let voiced = signal_type == SignalType::Voiced;
		let indices = Indices {
			signal_type,
			quant_offset_type: rng.int(0, 1) as usize,
			nlsf_interp_q2: if rng.int(0, 1) == 0 { 4 } else { rng.int(0, 3) as i8 },
			ltp_scale: rng.int(0, 2) as usize,
			seed: rng.int(0, 3) as i8,
			..Indices::default()
		};

		for coef in &mut control.pred_coef {
			for (i, coef) in coef.iter_mut().take(order).enumerate() {
				let q12 = if i == 0 { rng.int(1200, 2400) } else { rng.int(-80, 80) } as i16;
				*coef = f32::from(q12) / 4096.0;
			}
		}

		let base_lag = rng.int(2 * fs + 3, 18 * fs - 3);
		for k in 0..config.nb_subfr {
			let gain_q16 = 64 * rng.int(50 << 10, 300 << 10);
			control.gains[k] = gain_q16 as f32 / 65536.0;

			if voiced {
				control.pitch_l[k] = (base_lag + rng.int(-2, 2)).clamp(2 * fs, 18 * fs);
				for (j, base) in [120, 1600, 0, 1600, 120].into_iter().enumerate() {
					let q14 = if j == LTP_ORDER / 2 {
						rng.int(4900, 8200)
					} else {
						base + rng.int(-500, 500)
					};
					control.ltp_coef[k * LTP_ORDER + j] = q14 as f32 / 16384.0;
				}
				control.harm_shape_gain[k] = rng.float(0.0, 0.5);
			}
			for j in 0..config.shaping_lpc_order {
				control.ar[k * MAX_SHAPE_LPC_ORDER + j] = rng.float(-0.1, 0.1);
			}
			control.lf_ma_shp[k] = rng.float(-0.9, -0.5);
			control.lf_ar_shp[k] = rng.float(0.5, 0.9);
			control.tilt[k] = rng.float(-0.3, 0.0);
		}
		// Sometimes past 2.0, where the quantizer biases toward zero by more than a pulse.
		control.lambda = if rng.int(0, 3) == 0 {
			rng.float(2.0, 3.0)
		} else {
			rng.float(0.8, 1.6)
		};
		(control, indices)
	}

	/// A voiced-like input: a pitch pulse train through a resonance, plus noise.
	pub(in super::super) fn input(rng: &mut Rng, x: &mut [f32], period: i32) {
		let mut state = [0f32; 2];
		for (n, x) in x.iter_mut().enumerate() {
			let pulse = if period > 0 && n as i32 % period == 0 {
				8000.0
			} else {
				0.0
			};
			let y = pulse + rng.float(-300.0, 300.0) + 1.6 * state[0] - 0.8 * state[1];
			state = [y, state[0]];
			*x = y.clamp(-30000.0, 30000.0);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::super::super::channel::SignalType;
	use super::super::super::{MAX_FRAME_LENGTH, MAX_NB_SUBFR, Rate};
	use super::fixture::{Rng, config, frame, input, state};
	use super::{State, quantize};
	use crate::kernels::Isa;

	/// The delayed-decision quantizer's kernel, run with the CPU's SIMD, quantizes exactly as its
	/// scalar twin does, on plausible input and on input far beyond the quantization step. On a
	/// CPU without SIMD that kernels use, both run the twin.
	#[test]
	fn kernel_matches_scalar() {
		let mut rng = Rng(0x5eed);
		for rate in [Rate::Khz8, Rate::Khz12, Rate::Khz16] {
			for (nb_subfr, n_states, warping, shaping_order) in [
				(MAX_NB_SUBFR, 2, false, 16),
				(MAX_NB_SUBFR, 4, false, 24),
				(2, 4, true, 24),
				(MAX_NB_SUBFR, 1, true, 16),
				(MAX_NB_SUBFR, 3, true, 20),
			] {
				let config = config(rate, nb_subfr, n_states, warping, shaping_order);
				let mut scalar = state();
				scalar.isa = Isa::BASELINE;
				let mut kernel = state();
				kernel.isa = Isa::detect();
				for frame_ix in 0..16 {
					let signal_type = match rng.int(0, 3) {
						0 => SignalType::Inactive,
						1 => SignalType::Unvoiced,
						_ => SignalType::Voiced,
					};
					let (mut control, indices) = frame(&mut rng, &config, signal_type);
					let mut x = [0f32; MAX_FRAME_LENGTH];
					if frame_ix % 4 == 3 {
						control.gains = [1.0 / 64.0; MAX_NB_SUBFR];
						for (n, x) in x.iter_mut().enumerate() {
							*x = if (n / 7) % 2 == 0 { 30000.0 } else { -30000.0 };
						}
					} else {
						input(&mut rng, &mut x[..config.frame_length], control.pitch_l[0]);
					}
					let x = &x[..config.frame_length];

					let (mut scalar_indices, mut kernel_indices) = (indices, indices);
					let mut scalar_pulses = [0i8; MAX_FRAME_LENGTH];
					let mut kernel_pulses = [0i8; MAX_FRAME_LENGTH];
					quantize(
						&config,
						&control,
						&mut scalar_indices,
						&mut scalar,
						&mut scalar_pulses,
						x,
					);
					quantize(
						&config,
						&control,
						&mut kernel_indices,
						&mut kernel,
						&mut kernel_pulses,
						x,
					);

					let context = format!("{rate:?}, {nb_subfr} subframes, {n_states} states, frame {frame_ix}");
					assert_eq!(scalar_pulses, kernel_pulses, "{context}");
					assert_eq!(scalar_indices.seed, kernel_indices.seed, "{context}");
					assert_eq!(
						scalar,
						State {
							isa: scalar.isa,
							..kernel.clone()
						},
						"{context}"
					);
				}
			}
		}
	}
}
