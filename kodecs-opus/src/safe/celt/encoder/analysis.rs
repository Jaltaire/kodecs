//! The encoder's signal analysis: transients, tones, time-frequency resolution, allocation
//! trim, stereo, dynamic allocation, and the VBR target, from libopus's celt/celt_encoder.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2010 Xiph.Org Foundation, and 2008 Gregory Maxwell.

use std::f64::consts::PI;

use super::super::bands::haar1;
use super::super::energy::E_MEANS;
use super::super::math;
use super::super::pitch::inner_prod;
use super::super::rate;
use super::super::tables::{EBANDS, LOG_N, TF_SELECT_TABLE};
use super::super::{BANDS, MAX_FRAME, OVERLAP};
use super::{Analysis, BITRES, LEAK_BANDS};

/// libopus's `EPSILON` in a float build.
const EPSILON: f32 = 1e-15;

/// What the time-domain transient detector found.
pub(super) struct Transient {
	pub transient: bool,
	/// A transient too weak to code as one at low bitrates, which time-frequency resolution
	/// handles instead.
	pub weak: bool,
	/// How strong the transient is, from 0 up to about 1, boosting VBR.
	pub tf_estimate: f32,
	/// The channel with the strongest transient.
	pub tf_chan: usize,
}

/// Look for transients in each of the `channels` runs of `len` samples in `input`, from the
/// ratio of the frame's energy to the harmonic mean of its masking threshold.
pub(super) fn transient_analysis(
	input: &[f32],
	len: usize,
	channels: usize,
	allow_weak_transients: bool,
	tone_freq: f32,
	toneishness: f32,
) -> Transient {
	// Forward masking of 6.7 dB/ms, or 3.3 dB/ms at low bitrates, where coding transients
	// risks unstable energy and partial collapse.
	let forward_decay: f32 = if allow_weak_transients { 0.03125 } else { 0.0625 };
	let (mut mask_metric, tf_chan) = match channels {
		1 => mask_metric::<1>(input, len, forward_decay),
		_ => mask_metric::<2>(input, len, forward_decay),
	};
	let mut transient = mask_metric > 200;
	// Don't mistake a partial cycle of a very low tone for a transient.
	if toneishness > 0.98 && tone_freq < 0.026 {
		transient = false;
		mask_metric = 0;
	}
	let mut weak = false;
	if allow_weak_transients && transient && mask_metric < 600 {
		transient = false;
		weak = true;
	}
	let tf_max = math::max(0.0, f64::from(27 * mask_metric).sqrt() as f32 - 42.0);
	let tf_estimate = f64::from(0.0069f32 * math::min(163.0, tf_max)) - 0.139;
	let tf_estimate = (if 0.0 > tf_estimate { 0.0 } else { tf_estimate }).sqrt() as f32;
	Transient {
		transient,
		weak,
		tf_estimate,
		tf_chan,
	}
}

/// The largest unmasking metric of the `C` channels of `len` samples in `input`, and the channel
/// it came from.
fn mask_metric<const C: usize>(input: &[f32], len: usize, forward_decay: f32) -> (i32, usize) {
	// 6*64/x, trained on real data to minimize the average error.
	const INV_TABLE: [u8; 128] = [
		255, 255, 156, 110, 86, 70, 59, 51, 45, 40, 37, 33, 31, 28, 26, 25, 23, 22, 21, 20, 19, 18, 17, 16, 16, 15, 15,
		14, 13, 13, 12, 12, 12, 12, 11, 11, 11, 10, 10, 10, 9, 9, 9, 9, 9, 9, 8, 8, 8, 8, 8, 7, 7, 7, 7, 7, 7, 6, 6, 6,
		6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4,
		4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 2,
	];
	let len2 = len / 2;
	let mut tmp = [[0.0f32; MAX_FRAME + OVERLAP]; C];
	let thresholds = masking::<C>(input, len, forward_decay, &mut tmp);
	let mut mask_metric = 0;
	let mut tf_chan = 0;
	for (c, (tmp, (mean, max_e))) in tmp.iter().zip(thresholds).enumerate() {
		// The frame energy is the geometric mean of the energy and half the max.
		let mean = (f64::from(mean * max_e) * 0.5 * len2 as f64).sqrt() as f32;
		let norm = len2 as f32 / (EPSILON + mean);
		// The harmonic mean of the threshold over a quarter of the samples, skipping the
		// unreliable edges.
		let mut unmask = 0;
		for &t in tmp[12..len2 - 5].iter().step_by(4) {
			let id = math::floor_int(64.0 * norm * (t + EPSILON)).clamp(0, 127) as usize;
			unmask += i32::from(INV_TABLE[id]);
		}
		// Compensate for the quarter of the samples and the table's factor of six.
		let unmask = 64 * unmask * 4 / (6 * (len2 as i32 - 17));
		if unmask > mask_metric {
			tf_chan = c;
			mask_metric = unmask;
		}
	}
	(mask_metric, tf_chan)
}

/// The masking threshold of each of the `C` channels of `len` samples in `input`, high-passed
/// and smoothed by forward then backward masking into the first `len / 2` samples of `tmp`,
/// with each channel's energy and the threshold's maximum.
///
/// Each pass is a recursive filter, so stereo runs its two channels in lockstep: two
/// independent chains, each in the order of libopus's per-channel loops.
fn masking<const C: usize>(
	input: &[f32],
	len: usize,
	forward_decay: f32,
	tmp: &mut [[f32; MAX_FRAME + OVERLAP]; C],
) -> [(f32, f32); C] {
	let len2 = len / 2;
	// High-pass filter: (1 - 2*z^-1 + z^-2) / (1 - z^-1 + .5*z^-2).
	let (mut mem0, mut mem1) = ([0.0f32; C], [0.0f32; C]);
	for i in 0..len {
		for c in 0..C {
			let x = input[c * len + i];
			let y = mem0[c] + x;
			let mem00 = mem0[c];
			mem0[c] = mem0[c] - x + 0.5 * mem1[c];
			mem1[c] = x - mem00;
			tmp[c][i] = y;
		}
	}
	for tmp in tmp.iter_mut() {
		// The first few samples are bad, as the memory starts empty.
		tmp[..12].fill(0.0);
	}

	// The post-echo threshold, grouping samples by two.
	let mut mean = [0.0f32; C];
	let mut mem0 = [0.0f32; C];
	for i in 0..len2 {
		for c in 0..C {
			let tmp = &mut tmp[c];
			let x2 = tmp[2 * i] * tmp[2 * i] + tmp[2 * i + 1] * tmp[2 * i + 1];
			mean[c] += x2;
			mem0[c] = x2 + (1.0 - forward_decay) * mem0[c];
			tmp[i] = forward_decay * mem0[c];
		}
	}
	// The pre-echo threshold, from backward masking of 13.9 dB/ms.
	let mut mem0 = [0.0f32; C];
	let mut max_e = [0.0f32; C];
	for i in (0..len2).rev() {
		for c in 0..C {
			mem0[c] = tmp[c][i] + 0.875 * mem0[c];
			tmp[c][i] = 0.125 * mem0[c];
			max_e[c] = math::max(max_e[c], 0.125 * mem0[c]);
		}
	}
	std::array::from_fn(|c| (mean[c], max_e[c]))
}

/// Whether the band energies `new_e` rose suddenly over `old_e`, a transient the time-domain
/// detector missed.
pub(super) fn patch_transient_decision(
	new_e: &[f32; 2 * BANDS],
	old_e: &[f32; 2 * BANDS],
	start: usize,
	end: usize,
	channels: usize,
) -> bool {
	// Spread the old energy aggressively, -6 dB/Bark, to ignore irrelevant bands.
	let mut spread_old = [0.0f32; BANDS];
	let old = |i: usize| {
		if channels == 1 {
			old_e[i]
		} else {
			math::max(old_e[i], old_e[i + BANDS])
		}
	};
	spread_old[start] = old(start);
	for i in start + 1..end {
		spread_old[i] = math::max(spread_old[i - 1] - 1.0, old(i));
	}
	for i in (start..end - 1).rev() {
		spread_old[i] = math::max(spread_old[i], spread_old[i + 1] - 1.0);
	}
	// The mean increase.
	let first = start.max(2);
	let mut mean_diff = 0.0f32;
	for c in 0..channels {
		for i in first..end - 1 {
			let x1 = math::max(0.0, new_e[i + c * BANDS]);
			let x2 = math::max(0.0, spread_old[i]);
			mean_diff += math::max(0.0, x1 - x2);
		}
	}
	mean_diff /= (channels * (end - 1 - first)) as f32;
	mean_diff > 1.0
}

/// A least-squares fit of a two-tap predictor at `delay`, forward and backward, or none when
/// the system is ill-conditioned.
fn tone_lpc(x: &[f32], delay: usize) -> Option<[f32; 2]> {
	let len = x.len();
	assert!(len > 2 * delay, "{len} samples for delay {delay}");
	// The correlations of the forward covariance method.
	let (mut r00, mut r01, mut r02) = (0.0f32, 0.0f32, 0.0f32);
	for i in 0..len - 2 * delay {
		r00 += x[i] * x[i];
		r01 += x[i] * x[i + delay];
		r02 += x[i] * x[i + 2 * delay];
	}
	let mut edges = 0.0f32;
	for i in 0..delay {
		edges += x[len + i - 2 * delay] * x[len + i - 2 * delay] - x[i] * x[i];
	}
	let r11 = r00 + edges;
	let mut edges = 0.0f32;
	for i in 0..delay {
		edges += x[len + i - delay] * x[len + i - delay] - x[i + delay] * x[i + delay];
	}
	let r22 = r11 + edges;
	let mut edges = 0.0f32;
	for i in 0..delay {
		edges += x[len + i - 2 * delay] * x[len + i - delay] - x[i] * x[i + delay];
	}
	let r12 = r01 + edges;
	// Add the reversed, backward contribution.
	let (r00, r01, r11, r02, r12) = (r00 + r22, r01 + r12, 2.0 * r11, 2.0 * r02, r12 + r01);

	// Solve [r00, r01; r01, r11] * lpc = [r02; r12].
	let den = r00 * r11 - r01 * r01;
	if den < 0.001 * (r00 * r11) {
		return None;
	}
	let num1 = r02 * r11 - r01 * r12;
	let lpc1 = if num1 >= den {
		1.0
	} else if num1 <= -den {
		-1.0
	} else {
		num1 / den
	};
	let num0 = r00 * r12 - r02 * r01;
	let lpc0 = if 0.5 * num0 >= den {
		1.999999
	} else if 0.5 * num0 <= -den {
		-1.999999
	} else {
		num0 / den
	};
	Some([lpc0, lpc1])
}

/// Detect a pure or nearly pure tone in the `channels` runs of `n` samples in `input`,
/// returning its frequency in radians per sample (or -1) and how pure it is.
pub(super) fn tone_detect(input: &[f32], channels: usize, n: usize) -> (f32, f32) {
	let mut x = [0.0f32; MAX_FRAME + OVERLAP];
	let x = &mut x[..n];
	if channels == 2 {
		for (i, x) in x.iter_mut().enumerate() {
			*x = input[i] + input[i + n];
		}
	} else {
		x.copy_from_slice(&input[..n]);
	}
	let mut delay = 1;
	let mut lpc = tone_lpc(x, delay);
	// When the filter resonates too close to DC, retry downsampled.
	while delay <= 48000 / 3000 && lpc.is_none_or(|[lpc0, lpc1]| lpc0 > 1.0 && lpc1 < 0.0) {
		delay *= 2;
		lpc = tone_lpc(x, delay);
	}
	match lpc {
		// A filter with complex roots, whose squared radius is -lpc[1].
		Some([lpc0, lpc1]) if f64::from(lpc0 * lpc0) + 3.999999 * f64::from(lpc1) < 0.0 => {
			((f64::from(0.5 * lpc0).acos() / delay as f64) as f32, -lpc1)
		}
		_ => (-1.0, 0.0),
	}
}

/// The L1 norm of `tmp`, biased towards frequency resolution by `lm`.
fn l1_metric(tmp: &[f32], lm: i32, bias: f32) -> f32 {
	let mut l1 = 0.0f32;
	for &x in tmp {
		l1 += x.abs();
	}
	l1 + (lm as f32 * bias) * l1
}

/// Choose each band's time-frequency resolution change by comparing the L1 norms of its Haar
/// transforms, smoothed by a Viterbi search costing each change `lambda`, into `tf_res`.
/// Returns the table selector.
#[expect(
	clippy::too_many_arguments,
	reason = "mirrors libopus's tf_analysis, which the encoder calls once"
)]
pub(super) fn tf_analysis(
	len: usize,
	transient: bool,
	tf_res: &mut [i32; BANDS],
	lambda: i32,
	x: &[f32],
	n0: usize,
	lm: usize,
	tf_estimate: f32,
	tf_chan: usize,
	importance: &[i32; BANDS],
) -> usize {
	let lm_i = lm as i32;
	let bias = 0.04 * math::max(-0.25, 0.5 - tf_estimate);
	let mut metric = [0i32; BANDS];
	for i in 0..len {
		let n = (rate::band_width(i) as usize) << lm;
		// Too narrow to split down to LM -1.
		let narrow = rate::band_width(i) == 1;
		let mut tmp = [0.0f32; 22 << super::super::MAX_LM];
		let tmp = &mut tmp[..n];
		let first = tf_chan * n0 + ((EBANDS[i] as usize) << lm);
		tmp.copy_from_slice(&x[first..first + n]);
		let mut best_l1 = l1_metric(tmp, if transient { lm_i } else { 0 }, bias);
		let mut best_level = 0;
		// The -1 case, for transients.
		if transient && !narrow {
			let mut tmp1 = [0.0f32; 22 << super::super::MAX_LM];
			let tmp1 = &mut tmp1[..n];
			tmp1.copy_from_slice(tmp);
			haar1(tmp1, n >> lm, 1 << lm);
			let l1 = l1_metric(tmp1, lm_i + 1, bias);
			if l1 < best_l1 {
				best_l1 = l1;
				best_level = -1;
			}
		}
		let levels = lm_i + i32::from(!(transient || narrow));
		for k in 0..levels {
			let b = if transient { lm_i - k - 1 } else { k + 1 };
			haar1(tmp, n >> k, 1 << k);
			let l1 = l1_metric(tmp, b, bias);
			if l1 < best_l1 {
				best_l1 = l1;
				best_level = k + 1;
			}
		}
		// In Q1, to select the midpoint for narrow bands.
		metric[i] = if transient { 2 * best_level } else { -2 * best_level };
		// Bands that can't split to -1 take the halfway point, so as not to bias the decision.
		if narrow && (metric[i] == 0 || metric[i] == -2 * lm_i) {
			metric[i] -= 1;
		}
	}

	let row = &TF_SELECT_TABLE[lm];
	let t = 4 * usize::from(transient);
	let cost =
		|i: usize, sel: usize, res: usize| importance[i] * (metric[i] - 2 * i32::from(row[t + 2 * sel + res])).abs();
	let first_lambda = if transient { 0 } else { lambda };
	// Search for the optimal resolution with each table selector.
	let mut selcost = [0; 2];
	for (sel, selcost) in selcost.iter_mut().enumerate() {
		let mut cost0 = cost(0, sel, 0);
		let mut cost1 = cost(0, sel, 1) + first_lambda;
		for i in 1..len {
			let curr0 = cost0.min(cost1 + lambda);
			let curr1 = (cost0 + lambda).min(cost1);
			cost0 = curr0 + cost(i, sel, 0);
			cost1 = curr1 + cost(i, sel, 1);
		}
		*selcost = cost0.min(cost1);
	}
	// Only transients use the second selector, to be conservative.
	let tf_select = usize::from(selcost[1] < selcost[0] && transient);

	// The Viterbi forward pass.
	let mut path0 = [0i32; BANDS];
	let mut path1 = [0i32; BANDS];
	let mut cost0 = cost(0, tf_select, 0);
	let mut cost1 = cost(0, tf_select, 1) + first_lambda;
	for i in 1..len {
		let (from0, from1) = (cost0, cost1 + lambda);
		let curr0 = if from0 < from1 {
			path0[i] = 0;
			from0
		} else {
			path0[i] = 1;
			from1
		};
		let (from0, from1) = (cost0 + lambda, cost1);
		let curr1 = if from0 < from1 {
			path1[i] = 0;
			from0
		} else {
			path1[i] = 1;
			from1
		};
		cost0 = curr0 + cost(i, tf_select, 0);
		cost1 = curr1 + cost(i, tf_select, 1);
	}
	tf_res[len - 1] = i32::from(cost0 >= cost1);
	// The backward pass.
	for i in (0..len - 1).rev() {
		tf_res[i] = if tf_res[i + 1] == 1 { path1[i + 1] } else { path0[i + 1] };
	}
	tf_select
}

/// Choose the allocation trim, tilting bits towards low or high bands, from the inter-channel
/// correlation and spectral tilt. Updates the stereo saving estimate.
#[expect(
	clippy::too_many_arguments,
	reason = "mirrors libopus's alloc_trim_analysis, which the encoder calls once"
)]
pub(super) fn alloc_trim_analysis(
	x: &[f32],
	band_log_e: &[f32; 2 * BANDS],
	end: usize,
	lm: usize,
	channels: usize,
	n0: usize,
	analysis: Option<&Analysis>,
	stereo_saving: &mut f32,
	tf_estimate: f32,
	intensity: usize,
	equiv_rate: i32,
) -> i32 {
	// Lower trims help at low bitrates; at higher ones, it's less clear.
	let mut trim: f32 = if equiv_rate < 64000 {
		4.0
	} else if equiv_rate < 80000 {
		let frac = (equiv_rate - 64000) >> 10;
		4.0 + (1.0 / 16.0) * frac as f32
	} else {
		5.0
	};
	if channels == 2 {
		let band = |i: usize| (EBANDS[i] as usize) << lm..(EBANDS[i + 1] as usize) << lm;
		let correlation = |i: usize| {
			let bins = band(i);
			inner_prod(&x[bins.clone()], &x[n0 + bins.start..n0 + bins.end])
		};
		// The inter-channel correlation of the low frequencies.
		let mut sum = 0.0f32;
		for i in 0..8 {
			sum += correlation(i);
		}
		sum *= 1.0 / 8.0;
		sum = math::min(1.0, sum.abs());
		let mut min_xc = sum;
		for i in 8..intensity {
			min_xc = math::min(min_xc, correlation(i).abs());
		}
		min_xc = math::min(1.0, min_xc.abs());
		// Mid-side savings estimated from the low-frequency average and the minimum.
		let log_xc = math::log2(1.001 - sum * sum);
		let log_xc2 = math::max(0.5 * log_xc, math::log2(1.001 - min_xc * min_xc));
		trim += math::max(-4.0, 0.75 * log_xc);
		*stereo_saving = math::min(*stereo_saving + 0.25, -(0.5 * log_xc2));
	}

	// The spectral tilt.
	let mut diff = 0.0f32;
	for c in 0..channels {
		for i in 0..end - 1 {
			diff += band_log_e[i + c * BANDS] * (2 + 2 * i as i32 - end as i32) as f32;
		}
	}
	diff /= (channels * (end - 1)) as f32;
	trim -= math::max(-2.0, math::min(2.0, (diff + 1.0) / 6.0));
	trim -= 2.0 * tf_estimate;
	if let Some(analysis) = analysis {
		trim -= math::max(-2.0, math::min(2.0, 2.0 * (analysis.tonality_slope + 0.05)));
	}
	math::floor_int(0.5 + trim).clamp(0, 10)
}

/// Whether to code stereo as mid and side, from whether it has a smaller L1 norm than left
/// and right in the bands below 13.
pub(super) fn stereo_analysis(x: &[f32], lm: usize, n0: usize) -> bool {
	let mut sum_lr = EPSILON;
	let mut sum_ms = EPSILON;
	for j in 0..(EBANDS[13] as usize) << lm {
		let l = x[j];
		let r = x[n0 + j];
		let m = l + r;
		let s = l - r;
		sum_lr += l.abs() + r.abs();
		sum_ms += m.abs() + s.abs();
	}
	#[expect(clippy::approx_constant, reason = "libopus's literal, which rounds differently")]
	let half_sqrt_2 = 0.707107f32;
	sum_ms *= half_sqrt_2;
	// Bands below 8 need no angles at LM 1 and below.
	let thetas = if lm <= 1 { 13 - 8 } else { 13 };
	let bins = i32::from(EBANDS[13]) << (lm + 1);
	(bins + thetas) as f32 * sum_ms > bins as f32 * sum_lr
}

fn median_of_5(x: &[f32]) -> f32 {
	let t2 = x[2];
	let (mut t0, mut t1) = if x[0] > x[1] { (x[1], x[0]) } else { (x[0], x[1]) };
	let (mut t3, mut t4) = if x[3] > x[4] { (x[4], x[3]) } else { (x[3], x[4]) };
	if t0 > t3 {
		std::mem::swap(&mut t0, &mut t3);
		std::mem::swap(&mut t1, &mut t4);
	}
	if t2 > t1 {
		if t1 < t3 { math::min(t2, t3) } else { math::min(t4, t1) }
	} else if t2 < t3 {
		math::min(t1, t3)
	} else {
		math::min(t2, t4)
	}
}

fn median_of_3(x: &[f32]) -> f32 {
	let (t0, t1) = if x[0] > x[1] { (x[1], x[0]) } else { (x[0], x[1]) };
	let t2 = x[2];
	if t1 < t2 {
		t1
	} else if t0 < t2 {
		t2
	} else {
		t0
	}
}

/// What dynamic allocation analysis reads.
pub(super) struct Dynalloc<'a> {
	pub band_log_e: &'a [f32; 2 * BANDS],
	/// Band energies from the long MDCT, compensated for short blocks.
	pub band_log_e2: &'a [f32; 2 * BANDS],
	pub old_band_e: &'a [f32; 2 * BANDS],
	pub start: usize,
	pub end: usize,
	pub channels: usize,
	pub lsb_depth: u32,
	pub transient: bool,
	pub vbr: bool,
	pub constrained_vbr: bool,
	pub lm: usize,
	pub effective_bytes: i32,
	pub analysis: Option<&'a Analysis>,
	pub tone_freq: f32,
	pub toneishness: f32,
}

/// What dynamic allocation analysis decides.
pub(super) struct Boosts {
	/// Each band's boost, in boost quanta.
	pub offsets: [i32; BANDS],
	/// How much each band's resolution matters, for the time-frequency search.
	pub importance: [i32; BANDS],
	/// How much each band counts towards the spreading decision.
	pub spread_weight: [i32; BANDS],
	/// The largest band energy above the noise floor.
	pub max_depth: f32,
	/// The boosts' total, in eighth bits.
	pub tot_boost: i32,
}

/// Boost bands that stand out of a smoothed spectral envelope, where the allocation alone
/// would starve them, and weigh bands for spreading and time-frequency analysis.
pub(super) fn dynalloc_analysis(d: &Dynalloc) -> Boosts {
	let &Dynalloc {
		band_log_e,
		band_log_e2,
		old_band_e,
		start,
		end,
		channels,
		lsb_depth,
		transient,
		vbr,
		constrained_vbr,
		lm,
		effective_bytes,
		analysis,
		tone_freq,
		toneishness,
	} = d;
	let mut boosts = Boosts {
		offsets: [0; BANDS],
		importance: [0; BANDS],
		spread_weight: [0; BANDS],
		max_depth: -31.9,
		tot_boost: 0,
	};
	// The noise floor counts the means, the depth, the band widths, and the preemphasis,
	// about the square of the Bark band.
	let mut noise_floor = [0.0f32; BANDS];
	for (i, floor) in noise_floor.iter_mut().enumerate().take(end) {
		*floor = 0.0625 * f32::from(LOG_N[i]) + 0.5 + (9 - lsb_depth as i32) as f32 - E_MEANS[i]
			+ 0.0062 * (i + 5) as f32 * (i + 5) as f32;
	}
	for c in 0..channels {
		for i in 0..end {
			boosts.max_depth = math::max(boosts.max_depth, band_log_e[c * BANDS + i] - noise_floor[i]);
		}
	}

	// A simple masking model, to ignore fully masked bands in the spreading decision.
	{
		let mut mask = [0.0f32; BANDS];
		for i in 0..end {
			mask[i] = band_log_e[i] - noise_floor[i];
		}
		if channels == 2 {
			for i in 0..end {
				mask[i] = math::max(mask[i], band_log_e[BANDS + i] - noise_floor[i]);
			}
		}
		let sig = mask;
		for i in 1..end {
			mask[i] = math::max(mask[i], mask[i - 1] - 2.0);
		}
		for i in (0..end - 1).rev() {
			mask[i] = math::max(mask[i], mask[i + 1] - 3.0);
		}
		for i in 0..end {
			// The mask is never more than 72 dB below the peak, nor below the noise floor.
			let smr = sig[i] - math::max(math::max(0.0, boosts.max_depth - 12.0), mask[i]);
			let shift = 5.min(0.max(-math::floor_int(0.5 + smr)));
			boosts.spread_weight[i] = 32 >> shift;
		}
	}

	// Keep dynamic allocation from busting the budget: it starts at 24 kb/s for 20 ms frames
	// and 96 kb/s for 2.5 ms ones.
	if effective_bytes < 30 + 5 * lm as i32 {
		boosts.importance[start..end].fill(13);
		return boosts;
	}
	let mut follower = [0.0f32; 2 * BANDS];
	// The last band at least 3 dB above the one before, past which band-limited signals
	// would cause trouble.
	let mut last = 0;
	for c in 0..channels {
		let mut e3 = [0.0f32; BANDS];
		e3[..end].copy_from_slice(&band_log_e2[c * BANDS..c * BANDS + end]);
		if lm == 0 {
			// 2.5 ms frames' first 8 bands have one bin, so take the previous energy too.
			for i in 0..8.min(end) {
				e3[i] = math::max(band_log_e2[c * BANDS + i], old_band_e[c * BANDS + i]);
			}
		}
		let f = &mut follower[c * BANDS..c * BANDS + BANDS];
		f[0] = e3[0];
		for i in 1..end {
			if e3[i] > e3[i - 1] + 0.5 {
				last = i;
			}
			f[i] = math::min(f[i - 1] + 1.5, e3[i]);
		}
		for i in (0..last).rev() {
			f[i] = math::min(f[i], math::min(f[i + 1] + 2.0, e3[i]));
		}
		// Combine with a median filter so dynamic allocation doesn't trigger needlessly; the
		// offset keeps it conservative.
		let offset = 1.0;
		for i in 2..end - 2 {
			f[i] = math::max(f[i], median_of_5(&e3[i - 2..]) - offset);
		}
		let tmp = median_of_3(&e3[..]) - offset;
		f[0] = math::max(f[0], tmp);
		f[1] = math::max(f[1], tmp);
		let tmp = median_of_3(&e3[end - 3..]) - offset;
		f[end - 2] = math::max(f[end - 2], tmp);
		f[end - 1] = math::max(f[end - 1], tmp);
		for i in 0..end {
			f[i] = math::max(f[i], noise_floor[i]);
		}
	}
	if channels == 2 {
		for i in start..end {
			// Allow 24 dB of cross-talk.
			follower[BANDS + i] = math::max(follower[BANDS + i], follower[i] - 4.0);
			follower[i] = math::max(follower[i], follower[BANDS + i] - 4.0);
			follower[i] = 0.5
				* (math::max(0.0, band_log_e[i] - follower[i])
					+ math::max(0.0, band_log_e[BANDS + i] - follower[BANDS + i]));
		}
	} else {
		for i in start..end {
			follower[i] = math::max(0.0, band_log_e[i] - follower[i]);
		}
	}
	// No surround masking: its dynamic allocation is zero.
	for f in &mut follower[start..end] {
		*f = math::max(*f, 0.0);
	}
	for (importance, &f) in boosts.importance[start..end].iter_mut().zip(&follower[start..end]) {
		*importance = math::floor_int(0.5 + 13.0 * math::exp2(math::min(f, 4.0)));
	}
	// Halve the boost for non-transient CBR and CVBR frames.
	if (!vbr || constrained_vbr) && !transient {
		for f in &mut follower[start..end] {
			*f *= 0.5;
		}
	}
	for (i, f) in follower.iter_mut().enumerate().take(end).skip(start) {
		if i < 8 {
			*f *= 2.0;
		}
		if i >= 12 {
			*f *= 0.5;
		}
	}
	// Compensate for Opus under-allocating tones.
	if toneishness > 0.98 {
		let freq_bin = (0.5 + f64::from(tone_freq * 120.0) / PI).floor() as i32;
		let band = |i: usize| i32::from(EBANDS[i]);
		for (i, f) in follower.iter_mut().enumerate().take(end).skip(start) {
			let near = |margin: i32| freq_bin >= band(i) - margin && freq_bin <= band(i + 1) + margin;
			if near(0) {
				*f += 2.0;
			}
			if near(1) {
				*f += 1.0;
			}
			if near(2) {
				*f += 1.0;
			}
			if near(3) {
				*f += 0.5;
			}
		}
		if freq_bin >= band(end) {
			follower[end - 1] += 2.0;
			follower[end - 2] += 1.0;
		}
	}
	if let Some(analysis) = analysis {
		let leak = start.min(LEAK_BANDS)..end.min(LEAK_BANDS);
		for (f, &boost) in follower[leak.clone()].iter_mut().zip(&analysis.leak_boost[leak]) {
			*f += (1.0 / 64.0) * f32::from(boost);
		}
	}
	let c = channels as i32;
	for (i, &f) in follower.iter().enumerate().take(end).skip(start) {
		let f = math::min(f, 4.0);
		let width = (c * rate::band_width(i)) << lm;
		let (boost, boost_bits) = if width < 6 {
			let boost = f as i32;
			(boost, (boost * width) << BITRES)
		} else if width > 48 {
			let boost = (f * 8.0) as i32;
			(boost, ((boost * width) << BITRES) / 8)
		} else {
			let boost = (f * width as f32 / 6.0) as i32;
			(boost, (boost * 6) << BITRES)
		};
		// Limit CBR and non-transient CVBR boosts to 2/3 of the bits.
		if (!vbr || (constrained_vbr && !transient))
			&& (boosts.tot_boost + boost_bits) >> BITRES >> 3 > 2 * effective_bytes / 3
		{
			let cap = (2 * effective_bytes / 3) << BITRES << 3;
			boosts.offsets[i] = cap - boosts.tot_boost;
			boosts.tot_boost = cap;
			break;
		}
		boosts.offsets[i] = boost;
		boosts.tot_boost += boost_bits;
	}
	boosts
}

/// What the VBR target reads.
pub(super) struct Vbr<'a> {
	pub analysis: Option<&'a Analysis>,
	/// The target before analysis, in eighth bits.
	pub base_target: i32,
	pub lm: usize,
	/// The equivalent bitrate.
	pub bitrate: i32,
	pub last_coded_bands: usize,
	pub channels: usize,
	pub intensity: usize,
	pub constrained_vbr: bool,
	pub stereo_saving: f32,
	pub tot_boost: i32,
	pub tf_estimate: f32,
	pub pitch_change: bool,
	pub max_depth: f32,
	pub temporal_vbr: f32,
}

/// The VBR target in eighth bits, from the base target adjusted for activity, stereo savings,
/// dynamic allocation, transients, tonality, depth, and temporal variation.
pub(super) fn compute_vbr(v: &Vbr) -> i32 {
	let &Vbr {
		analysis,
		base_target,
		lm,
		bitrate,
		last_coded_bands,
		channels,
		intensity,
		constrained_vbr,
		stereo_saving,
		tot_boost,
		tf_estimate,
		pitch_change,
		max_depth,
		temporal_vbr,
	} = v;
	let coded_bands = if last_coded_bands != 0 { last_coded_bands } else { BANDS };
	let mut coded_bins = i32::from(EBANDS[coded_bands]) << lm;
	if channels == 2 {
		coded_bins += i32::from(EBANDS[intensity.min(coded_bands)]) << lm;
	}
	let mut target = base_target;
	if let Some(analysis) = analysis
		&& f64::from(analysis.activity) < 0.4
	{
		target -= ((coded_bins << BITRES) as f32 * (0.4 - analysis.activity)) as i32;
	}
	// Stereo savings.
	if channels == 2 {
		let coded_stereo_bands = intensity.min(coded_bands);
		let coded_stereo_dof = (i32::from(EBANDS[coded_stereo_bands]) << lm) - coded_stereo_bands as i32;
		// The most bits a mono signal could save.
		let max_frac = 0.8 * coded_stereo_dof as f32 / coded_bins as f32;
		let stereo_saving = math::min(stereo_saving, 1.0);
		target -= math::min(
			max_frac * target as f32,
			(stereo_saving - 0.1) * (coded_stereo_dof << BITRES) as f32,
		) as i32;
	}
	// Boost for dynamic allocation, less its average.
	target += tot_boost - (19 << lm);
	// Boost transients, less their average.
	let tf_calibration = 0.044f32;
	target += ((tf_estimate - tf_calibration) * target as f32) as i32;
	// Boost tonality, less its average.
	if let Some(analysis) = analysis {
		let tonal = math::max(0.0, analysis.tonality - 0.15) - 0.12;
		let mut tonal_target = target + ((coded_bins << BITRES) as f32 * 1.2 * tonal) as i32;
		if pitch_change {
			tonal_target += ((coded_bins << BITRES) as f32 * 0.8) as i32;
		}
		target = tonal_target;
	}
	{
		let bins = i32::from(EBANDS[BANDS - 2]) << lm;
		let floor_depth = ((((channels as i32) * bins) << BITRES) as f32 * max_depth) as i32;
		let floor_depth = floor_depth.max(target >> 2);
		target = target.min(floor_depth);
	}
	// Constrained VBR can't hold a higher rate for long, so stay closer to the base.
	if constrained_vbr {
		target = base_target + (0.67 * (target - base_target) as f32) as i32;
	}
	if tf_estimate < 0.2 {
		let amount = 0.0000031 * (96000 - bitrate).clamp(0, 32000) as f32;
		let tvbr_factor = temporal_vbr * amount;
		target += (tvbr_factor * target as f32) as i32;
	}
	// Never more than double the rate.
	target.min(2 * base_target)
}

/// The first threshold `val` falls below, sticking to `prev` within its hysteresis.
pub(super) fn hysteresis_decision(val: i32, thresholds: &[i32], hysteresis: &[i32], prev: usize) -> usize {
	let mut i = thresholds.iter().position(|&t| val < t).unwrap_or(thresholds.len());
	if i > prev && val < thresholds[prev] + hysteresis[prev] {
		i = prev;
	}
	if i < prev && val > thresholds[prev - 1] - hysteresis[prev - 1] {
		i = prev;
	}
	i
}
