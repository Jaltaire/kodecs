//! Pitch estimation, from silk/float/pitch_analysis_core_FLP.c and sort_FLP.c, with the
//! fixed-point resamplers it uses from silk/resampler_down2.c and resampler_down2_3.c, and the
//! tables of silk/pitch_est_tables.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::MAX_NB_SUBFR;
use super::super::fixed::{rshift_round, sat16, smlawb, smulbb, smulwb};
use super::super::resampler::ar2;
use super::super::tables::{CB_LAGS_STAGE2, CB_LAGS_STAGE2_10_MS, CB_LAGS_STAGE3, CB_LAGS_STAGE3_10_MS};
use super::dsp::{energy, float2short, inner_product, log2, short2float};
use crate::safe::celt::pitch_xcorr;

const PE_SUBFR_LENGTH_MS: usize = 5;
const PE_LTP_MEM_LENGTH_MS: usize = 4 * PE_SUBFR_LENGTH_MS;
const PE_MAX_FRAME_LENGTH_MS: usize = PE_LTP_MEM_LENGTH_MS + MAX_NB_SUBFR * PE_SUBFR_LENGTH_MS;
/// 18 ms: 56 Hz.
const PE_MAX_LAG_MS: usize = 18;
/// 2 ms: 500 Hz.
const PE_MIN_LAG_MS: usize = 2;
const PE_MAX_LAG: usize = PE_MAX_LAG_MS * 16;
const PE_D_SRCH_LENGTH: usize = 24;
const PE_NB_STAGE3_LAGS: usize = 5;
const PE_NB_CBKS_STAGE2: usize = 3;
const PE_NB_CBKS_STAGE2_EXT: usize = 11;
const PE_NB_CBKS_STAGE3_MAX: usize = 34;
const PE_NB_CBKS_STAGE3_10MS: usize = 12;
const PE_NB_CBKS_STAGE2_10MS: usize = 3;
/// Logarithmic weighting towards short lags.
const PE_SHORTLAG_BIAS: f32 = 0.2;
/// Logarithmic weighting towards the previous lag.
const PE_PREVLAG_BIAS: f32 = 0.2;
const PE_FLATCONTOUR_BIAS: f32 = 0.05;
/// `SILK_PE_MIN_COMPLEX`.
const PE_MIN_COMPLEX: usize = 0;
const PE_MAX_COMPLEX: usize = 2;
/// Correlations stage 3 computes per subframe, at most.
const SCRATCH_SIZE: usize = 22;
/// The 4 kHz correlations stage 1 searches.
const STAGE1_LAGS: usize = PE_MAX_LAG_MS * 4 - PE_MIN_LAG_MS * 4 + 1;
/// Rows of `C` in C: lags at 8 kHz, plus margin for codebook offsets.
const C_LAGS: usize = (PE_MAX_LAG >> 1) + 5;

/// `silk_Lag_range_stage3`: each subframe's lag offsets for each complexity.
const LAG_RANGE_STAGE3: [[[i8; 2]; MAX_NB_SUBFR]; PE_MAX_COMPLEX + 1] = [
	[[-5, 8], [-1, 6], [-1, 6], [-4, 10]],
	[[-6, 10], [-2, 6], [-1, 6], [-5, 10]],
	[[-9, 12], [-3, 7], [-2, 7], [-7, 13]],
];
/// `silk_nb_cbk_searchs_stage3`.
const NB_CBK_SEARCHS_STAGE3: [usize; PE_MAX_COMPLEX + 1] = [16, 24, PE_NB_CBKS_STAGE3_MAX];
/// `silk_Lag_range_stage3_10_ms`.
const LAG_RANGE_STAGE3_10_MS: [[i8; 2]; MAX_NB_SUBFR >> 1] = [[-3, 7], [-2, 7]];

/// Stage 3's per-subframe, per-codebook, per-lag correlations or energies.
type Stage3 = [[[f32; PE_NB_STAGE3_LAGS]; PE_NB_CBKS_STAGE3_MAX]; MAX_NB_SUBFR];

/// The pitch estimate of a voiced frame.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Pitch {
	/// Each subframe's lag in samples.
	pub lags: [i32; MAX_NB_SUBFR],
	pub lag_index: i16,
	pub contour_index: i8,
}

/// Stage 2's lag codebook entry for subframe `i`, codebook `j`.
fn cb_lag_stage2(nb_subfr: usize, i: usize, j: usize) -> i32 {
	i32::from(if nb_subfr == MAX_NB_SUBFR {
		CB_LAGS_STAGE2[i][j]
	} else {
		CB_LAGS_STAGE2_10_MS[i][j]
	})
}

/// Stage 3's lag codebook entry for subframe `i`, codebook `j`.
fn cb_lag_stage3(nb_subfr: usize, i: usize, j: usize) -> i32 {
	i32::from(if nb_subfr == MAX_NB_SUBFR {
		CB_LAGS_STAGE3[i][j]
	} else {
		CB_LAGS_STAGE3_10_MS[i][j]
	})
}

/// Stage 3's lag range for subframe `k`, and how many codebooks it searches.
fn stage3_range(nb_subfr: usize, complexity: usize, k: usize) -> ([i32; 2], usize) {
	if nb_subfr == MAX_NB_SUBFR {
		(
			LAG_RANGE_STAGE3[complexity][k].map(i32::from),
			NB_CBK_SEARCHS_STAGE3[complexity],
		)
	} else {
		(LAG_RANGE_STAGE3_10_MS[k].map(i32::from), PE_NB_CBKS_STAGE3_10MS)
	}
}

/// `silk_pitch_analysis_core_FLP` on `frame` (`PE_FRAME_LENGTH_MS * fs_khz` samples): the
/// pitch of a voiced frame, or `None` for an unvoiced one (where C zeroes the lags and
/// indices). `ltp_corr` holds the previous frame's normalized correlation and receives this
/// frame's; `prev_lag` is the previous frame's last lag, or 0 if unvoiced. `complexity` is
/// 0 to 2.
#[expect(clippy::too_many_arguments, reason = "mirrors the C function")]
pub(super) fn analyze(
	frame: &[f32],
	ltp_corr: &mut f32,
	prev_lag: i32,
	search_thres1: f32,
	search_thres2: f32,
	fs_khz: usize,
	complexity: usize,
	nb_subfr: usize,
) -> Option<Pitch> {
	assert!(matches!(fs_khz, 8 | 12 | 16), "pitch analysis at {fs_khz} kHz");
	assert!(
		(PE_MIN_COMPLEX..=PE_MAX_COMPLEX).contains(&complexity),
		"pitch complexity {complexity}"
	);
	assert!(
		nb_subfr == MAX_NB_SUBFR || nb_subfr == MAX_NB_SUBFR >> 1,
		"{nb_subfr} subframes"
	);

	let frame_ms = PE_LTP_MEM_LENGTH_MS + nb_subfr * PE_SUBFR_LENGTH_MS;
	let frame_length = frame_ms * fs_khz;
	let frame_length_4khz = frame_ms * 4;
	let frame_length_8khz = frame_ms * 8;
	let sf_length = PE_SUBFR_LENGTH_MS * fs_khz;
	let sf_length_4khz = PE_SUBFR_LENGTH_MS * 4;
	let sf_length_8khz = PE_SUBFR_LENGTH_MS * 8;
	let min_lag = (PE_MIN_LAG_MS * fs_khz) as i32;
	let min_lag_4khz = PE_MIN_LAG_MS * 4;
	let min_lag_8khz = PE_MIN_LAG_MS * 8;
	let max_lag = (PE_MAX_LAG_MS * fs_khz) as i32 - 1;
	let max_lag_4khz = PE_MAX_LAG_MS * 4;
	let max_lag_8khz = PE_MAX_LAG_MS * 8 - 1;
	let frame = &frame[..frame_length];

	// Resample to 8 kHz.
	let mut frame_8khz = [0.0f32; PE_MAX_FRAME_LENGTH_MS * 8];
	let mut frame_8_fix = [0i16; PE_MAX_FRAME_LENGTH_MS * 8];
	match fs_khz {
		16 => {
			let mut frame_16_fix = [0i16; PE_MAX_FRAME_LENGTH_MS * 16];
			float2short(&mut frame_16_fix[..frame_length], frame);
			down2(
				&mut [0; 2],
				&mut frame_8_fix[..frame_length_8khz],
				&frame_16_fix[..frame_length],
			);
			short2float(&mut frame_8khz[..frame_length_8khz], &frame_8_fix[..frame_length_8khz]);
		}
		12 => {
			let mut frame_12_fix = [0i16; PE_MAX_FRAME_LENGTH_MS * 12];
			float2short(&mut frame_12_fix[..frame_length], frame);
			down2_3(
				&mut [0; 6],
				&mut frame_8_fix[..frame_length_8khz],
				&frame_12_fix[..frame_length],
			);
			short2float(&mut frame_8khz[..frame_length_8khz], &frame_8_fix[..frame_length_8khz]);
		}
		_ => float2short(&mut frame_8_fix[..frame_length_8khz], frame),
	}

	// Decimate again to 4 kHz.
	let mut frame_4_fix = [0i16; PE_MAX_FRAME_LENGTH_MS * 4];
	let mut frame_4khz = [0.0f32; PE_MAX_FRAME_LENGTH_MS * 4];
	down2(
		&mut [0; 2],
		&mut frame_4_fix[..frame_length_4khz],
		&frame_8_fix[..frame_length_8khz],
	);
	short2float(&mut frame_4khz[..frame_length_4khz], &frame_4_fix[..frame_length_4khz]);
	let frame_4khz = &mut frame_4khz[..frame_length_4khz];

	// Low-pass filter. The samples are whole numbers, so C's float-to-int round trip in
	// `silk_ADD_SAT16` is exact.
	for i in (1..frame_length_4khz).rev() {
		frame_4khz[i] = f32::from(sat16(frame_4khz[i] as i32 + frame_4khz[i - 1] as i32));
	}

	// First stage, at 4 kHz.
	let mut c = [[0.0f32; C_LAGS]; MAX_NB_SUBFR];
	let mut xcorr = [0.0f32; STAGE1_LAGS];
	let mut target = sf_length_4khz << 2;
	for _ in 0..nb_subfr >> 1 {
		let target_slice = &frame_4khz[target..target + sf_length_8khz];
		let mut basis = target - min_lag_4khz;
		pitch_xcorr(target_slice, &frame_4khz[target - max_lag_4khz..], &mut xcorr);

		let mut cross_corr = f64::from(xcorr[max_lag_4khz - min_lag_4khz]);
		let mut normalizer = energy(target_slice)
			+ energy(&frame_4khz[basis..basis + sf_length_8khz])
			+ f64::from(sf_length_8khz as f32 * 4000.0);
		c[0][min_lag_4khz] += (2.0 * cross_corr / normalizer) as f32;

		// The normalizer is recursive from here on.
		for d in min_lag_4khz + 1..=max_lag_4khz {
			basis -= 1;
			cross_corr = f64::from(xcorr[max_lag_4khz - d]);
			let new = f64::from(frame_4khz[basis]);
			let old = f64::from(frame_4khz[basis + sf_length_8khz]);
			normalizer += new * new - old * old;
			c[0][d] += (2.0 * cross_corr / normalizer) as f32;
		}
		target += sf_length_8khz;
	}

	// Bias towards short lags.
	for i in (min_lag_4khz..=max_lag_4khz).rev() {
		c[0][i] -= c[0][i] * i as f32 / 4096.0;
	}

	let mut length_d_srch = 4 + 2 * complexity;
	let mut d_srch = [0usize; PE_D_SRCH_LENGTH];
	insertion_sort_decreasing(&mut c[0][min_lag_4khz..=max_lag_4khz], &mut d_srch, length_d_srch);

	// Escape if the correlation is already very low.
	let cmax = c[0][min_lag_4khz];
	if cmax < 0.2 {
		*ltp_corr = 0.0;
		return None;
	}

	// Keep the sorted lags above the threshold, as 8 kHz lags.
	let threshold = search_thres1 * cmax;
	for i in 0..length_d_srch {
		if c[0][min_lag_4khz + i] > threshold {
			d_srch[i] = (d_srch[i] + min_lag_4khz) << 1;
		} else {
			length_d_srch = i;
			break;
		}
	}
	assert!(length_d_srch > 0);

	let mut d_comp = [0i16; C_LAGS];
	for &d in &d_srch[..length_d_srch] {
		d_comp[d] = 1;
	}

	// Widen each candidate to its neighbours.
	for i in (min_lag_8khz..=max_lag_8khz + 3).rev() {
		d_comp[i] += d_comp[i - 1] + d_comp[i - 2];
	}
	length_d_srch = 0;
	for i in min_lag_8khz..=max_lag_8khz {
		if d_comp[i + 1] > 0 {
			d_srch[length_d_srch] = i;
			length_d_srch += 1;
		}
	}

	// Widen again to the lags stage 2's codebooks reach, compacting them in place.
	for i in (min_lag_8khz..=max_lag_8khz + 3).rev() {
		d_comp[i] += d_comp[i - 1] + d_comp[i - 2] + d_comp[i - 3];
	}
	let mut length_d_comp = 0;
	for i in min_lag_8khz..max_lag_8khz + 4 {
		if d_comp[i] > 0 {
			d_comp[length_d_comp] = (i - 2) as i16;
			length_d_comp += 1;
		}
	}

	// Second stage, at 8 kHz, on lags near the first stage's candidates: each subframe's
	// energy projected onto its history.
	c = [[0.0; C_LAGS]; MAX_NB_SUBFR];
	let signal_8khz: &[f32] = if fs_khz == 8 { frame } else { &frame_8khz };
	let mut target = PE_LTP_MEM_LENGTH_MS * 8;
	for row in c.iter_mut().take(nb_subfr) {
		let target_slice = &signal_8khz[target..target + sf_length_8khz];
		let energy_tmp = energy(target_slice) + 1.0;
		for &d in &d_comp[..length_d_comp] {
			let d = d as usize;
			let basis = &signal_8khz[target - d..target - d + sf_length_8khz];
			let cross_corr = inner_product(basis, target_slice);
			row[d] = if cross_corr > 0.0 {
				(2.0 * cross_corr / (energy(basis) + energy_tmp)) as f32
			} else {
				0.0
			};
		}
		target += sf_length_8khz;
	}

	// Search over the lags and the lag codebook.
	let mut ccmax = 0.0f32;
	let mut ccmax_b = -1000.0f32;
	let mut cbimax = 0;
	let mut lag = None;

	let mut prev_lag = prev_lag;
	let prev_lag_log2 = if prev_lag > 0 {
		if fs_khz == 12 {
			prev_lag = (prev_lag << 1) / 3;
		} else if fs_khz == 16 {
			prev_lag >>= 1;
		}
		log2(f64::from(prev_lag as f32))
	} else {
		0.0
	};

	let nb_cbk_search = if nb_subfr == MAX_NB_SUBFR {
		// At 8 kHz this is the last stage, so search the larger codebook.
		if fs_khz == 8 && complexity > PE_MIN_COMPLEX {
			PE_NB_CBKS_STAGE2_EXT
		} else {
			PE_NB_CBKS_STAGE2
		}
	} else {
		PE_NB_CBKS_STAGE2_10MS
	};

	let mut cc = [0.0f32; PE_NB_CBKS_STAGE2_EXT];
	for &d in &d_srch[..length_d_srch] {
		for (j, cc) in cc.iter_mut().enumerate().take(nb_cbk_search) {
			*cc = 0.0;
			for (i, row) in c.iter().enumerate().take(nb_subfr) {
				*cc += row[(d as i32 + cb_lag_stage2(nb_subfr, i, j)) as usize];
			}
		}
		let mut ccmax_new = -1000.0f32;
		let mut cbimax_new = 0;
		for (i, &cc) in cc.iter().enumerate().take(nb_cbk_search) {
			if cc > ccmax_new {
				ccmax_new = cc;
				cbimax_new = i;
			}
		}

		// Bias towards shorter lags.
		let lag_log2 = log2(f64::from(d as f32));
		let mut ccmax_new_b = ccmax_new - PE_SHORTLAG_BIAS * nb_subfr as f32 * lag_log2;

		// Bias towards the previous lag.
		if prev_lag > 0 {
			let mut delta_lag_log2_sqr = lag_log2 - prev_lag_log2;
			delta_lag_log2_sqr *= delta_lag_log2_sqr;
			ccmax_new_b -=
				PE_PREVLAG_BIAS * nb_subfr as f32 * *ltp_corr * delta_lag_log2_sqr / (delta_lag_log2_sqr + 0.5);
		}

		// The biased maximum, if correlated enough to be voiced.
		if ccmax_new_b > ccmax_b && ccmax_new > nb_subfr as f32 * search_thres2 {
			ccmax_b = ccmax_new_b;
			ccmax = ccmax_new;
			lag = Some(d as i32);
			cbimax = cbimax_new;
		}
	}

	let Some(lag) = lag else {
		*ltp_corr = 0.0;
		return None;
	};

	*ltp_corr = ccmax / nb_subfr as f32;

	let mut pitch = Pitch::default();
	if fs_khz > 8 {
		// Search the original signal, compensating for the decimation.
		let lag = if fs_khz == 12 {
			rshift_round(smulbb(lag, 3), 1)
		} else {
			lag << 1
		};
		let lag = lag.clamp(min_lag, max_lag);
		let start_lag = (lag - 2).max(min_lag);
		let end_lag = (lag + 2).min(max_lag);
		let mut lag_new = lag;
		cbimax = 0;
		let mut ccmax = -1000.0f32;

		let mut cross_corr_st3 = [[[0.0f32; PE_NB_STAGE3_LAGS]; PE_NB_CBKS_STAGE3_MAX]; MAX_NB_SUBFR];
		let mut energies_st3 = cross_corr_st3;
		calc_corr_st3(&mut cross_corr_st3, frame, start_lag, sf_length, nb_subfr, complexity);
		calc_energy_st3(&mut energies_st3, frame, start_lag, sf_length, nb_subfr, complexity);

		let contour_bias = PE_FLATCONTOUR_BIAS / lag as f32;
		let nb_cbk_search = stage3_range(nb_subfr, complexity, 0).1;

		let target = PE_LTP_MEM_LENGTH_MS * fs_khz;
		let energy_tmp = energy(&frame[target..target + nb_subfr * sf_length]) + 1.0;
		for (lag_counter, d) in (start_lag..=end_lag).enumerate() {
			for j in 0..nb_cbk_search {
				let mut cross_corr = 0.0f64;
				let mut energy = energy_tmp;
				for k in 0..nb_subfr {
					cross_corr += f64::from(cross_corr_st3[k][j][lag_counter]);
					energy += f64::from(energies_st3[k][j][lag_counter]);
				}
				let ccmax_new = if cross_corr > 0.0 {
					// Reduced by the flatness of the contour.
					(2.0 * cross_corr / energy) as f32 * (1.0 - contour_bias * j as f32)
				} else {
					0.0
				};

				// C checks the 20 ms codebook's range even for 10 ms frames.
				if ccmax_new > ccmax && d + i32::from(CB_LAGS_STAGE3[0][j]) <= max_lag {
					ccmax = ccmax_new;
					lag_new = d;
					cbimax = j;
				}
			}
		}

		for (k, out) in pitch.lags.iter_mut().enumerate().take(nb_subfr) {
			*out = (lag_new + cb_lag_stage3(nb_subfr, k, cbimax)).clamp(min_lag, (PE_MAX_LAG_MS * fs_khz) as i32);
		}
		pitch.lag_index = (lag_new - min_lag) as i16;
	} else {
		for (k, out) in pitch.lags.iter_mut().enumerate().take(nb_subfr) {
			*out = (lag + cb_lag_stage2(nb_subfr, k, cbimax)).clamp(min_lag_8khz as i32, (PE_MAX_LAG_MS * 8) as i32);
		}
		pitch.lag_index = (lag - min_lag_8khz as i32) as i16;
	}
	pitch.contour_index = cbimax as i8;
	assert!(pitch.lag_index >= 0);
	Some(pitch)
}

/// `silk_P_Ana_calc_corr_st3`: the correlations stage 3 needs, covering the lag codebook for
/// every lag within 2 of the estimate.
fn calc_corr_st3(
	cross_corr_st3: &mut Stage3,
	frame: &[f32],
	start_lag: i32,
	sf_length: usize,
	nb_subfr: usize,
	complexity: usize,
) {
	let mut scratch_mem = [0.0f32; SCRATCH_SIZE];
	let mut xcorr = [0.0f32; SCRATCH_SIZE];
	// The middle of the frame.
	let mut target = sf_length << 2;
	for (k, out) in cross_corr_st3.iter_mut().enumerate().take(nb_subfr) {
		let ([lag_low, lag_high], nb_cbk_search) = stage3_range(nb_subfr, complexity, k);
		let count = (lag_high - lag_low + 1) as usize;
		let basis = target - (start_lag + lag_high) as usize;
		pitch_xcorr(&frame[target..target + sf_length], &frame[basis..], &mut xcorr[..count]);
		// Reversed, so lag_low comes first.
		for (scratch, &x) in scratch_mem.iter_mut().zip(xcorr[..count].iter().rev()) {
			*scratch = x;
		}

		for (i, out) in out.iter_mut().enumerate().take(nb_cbk_search) {
			let idx = (cb_lag_stage3(nb_subfr, k, i) - lag_low) as usize;
			out.copy_from_slice(&scratch_mem[idx..idx + PE_NB_STAGE3_LAGS]);
		}
		target += sf_length;
	}
}

/// `silk_P_Ana_calc_energy_st3`: the energies stage 3 needs, computed recursively over lags.
fn calc_energy_st3(
	energies_st3: &mut Stage3,
	frame: &[f32],
	start_lag: i32,
	sf_length: usize,
	nb_subfr: usize,
	complexity: usize,
) {
	let mut scratch_mem = [0.0f32; SCRATCH_SIZE];
	let mut target = sf_length << 2;
	for (k, out) in energies_st3.iter_mut().enumerate().take(nb_subfr) {
		let ([lag_low, lag_high], nb_cbk_search) = stage3_range(nb_subfr, complexity, k);
		let basis = target - (start_lag + lag_low) as usize;

		let mut energy = energy(&frame[basis..basis + sf_length]) + 1e-3;
		scratch_mem[0] = energy as f32;
		let lag_diff = (lag_high - lag_low + 1) as usize;
		for i in 1..lag_diff {
			// Remove the sample leaving the window, then add the one entering it.
			let old = f64::from(frame[basis + sf_length - i]);
			energy -= old * old;
			let new = f64::from(frame[basis - i]);
			energy += new * new;
			scratch_mem[i] = energy as f32;
		}

		for (i, out) in out.iter_mut().enumerate().take(nb_cbk_search) {
			let idx = (cb_lag_stage3(nb_subfr, k, i) - lag_low) as usize;
			out.copy_from_slice(&scratch_mem[idx..idx + PE_NB_STAGE3_LAGS]);
		}
		target += sf_length;
	}
}

/// `silk_insertion_sort_decreasing_FLP`: sort the `k` largest values of `a` to its front in
/// decreasing order, with their original positions in `idx`. The rest of `a` is left in an
/// unspecified order.
fn insertion_sort_decreasing(a: &mut [f32], idx: &mut [usize], k: usize) {
	assert!(k > 0 && a.len() >= k);
	for (i, idx) in idx.iter_mut().enumerate().take(k) {
		*idx = i;
	}

	// Sort the first k.
	for i in 1..k {
		let value = a[i];
		let mut j = i;
		while j > 0 && value > a[j - 1] {
			a[j] = a[j - 1];
			idx[j] = idx[j - 1];
			j -= 1;
		}
		a[j] = value;
		idx[j] = i;
	}

	// Insert any larger remaining value, spending no work on the order past k.
	for i in k..a.len() {
		let value = a[i];
		if value > a[k - 1] {
			let mut j = k - 1;
			while j > 0 && value > a[j - 1] {
				a[j] = a[j - 1];
				idx[j] = idx[j - 1];
				j -= 1;
			}
			a[j] = value;
			idx[j] = i;
		}
	}
}

/// `silk_resampler_down2_0` and `silk_resampler_down2_1`: the two all-pass coefficients.
const DOWN2_0: i32 = 9872;
const DOWN2_1: i32 = 39809 - 65536;

/// `silk_resampler_down2`: halve the rate of `input` into `out` (half as long), in Q10.
fn down2(s: &mut [i32; 2], out: &mut [i16], input: &[i16]) {
	for (out, &[even, odd]) in out.iter_mut().zip(input.as_chunks::<2>().0) {
		// All-pass section for the even sample.
		let in32 = i32::from(even) << 10;
		let y = in32 - s[0];
		let x = smlawb(y, y, DOWN2_1);
		let mut out32 = s[0] + x;
		s[0] = in32 + x;

		// All-pass section for the odd sample, added to the even one's output.
		let in32 = i32::from(odd) << 10;
		let y = in32 - s[1];
		let x = smulwb(y, DOWN2_0);
		out32 += s[1];
		out32 += x;
		s[1] = in32 + x;

		*out = sat16(rshift_round(out32, 11));
	}
}

/// `ORDER_FIR` in resampler_down2_3.c.
const ORDER_FIR: usize = 4;
/// `RESAMPLER_MAX_BATCH_SIZE_IN`: 10 ms at 48 kHz.
const MAX_BATCH_SIZE_IN: usize = 10 * 48;
/// `silk_Resampler_2_3_COEFS_LQ`: the AR filter, then the interpolation taps.
const COEFS_2_3_LQ: [i16; 6] = [-2797, -6507, 4697, 10739, 1567, 8276];

/// `silk_resampler_down2_3`: resample `input` to 2/3 of its rate into `out`, at low quality.
/// `s` holds the FIR history, then the AR filter's state.
fn down2_3(s: &mut [i32; 6], out: &mut [i16], mut input: &[i16]) {
	let coef = |i: usize| i32::from(COEFS_2_3_LQ[i]);
	let mut buf = [0i32; MAX_BATCH_SIZE_IN + ORDER_FIR];
	buf[..ORDER_FIR].copy_from_slice(&s[..ORDER_FIR]);
	let (fir_state, ar_state) = s.split_at_mut(ORDER_FIR);
	let ar_state: &mut [i32; 2] = ar_state.try_into().expect("two AR states");
	let mut out = out.iter_mut();
	let n_samples_in = loop {
		let n_samples_in = input.len().min(MAX_BATCH_SIZE_IN);

		// Second-order AR filter, to Q8.
		ar2(
			ar_state,
			&mut buf[ORDER_FIR..ORDER_FIR + n_samples_in],
			&input[..n_samples_in],
			[COEFS_2_3_LQ[0], COEFS_2_3_LQ[1]],
		);

		// Interpolate the filtered signal, two outputs per three inputs.
		let mut b = 0;
		let mut counter = n_samples_in as i32;
		while counter > 2 {
			let mut res_q6 = smulwb(buf[b], coef(2));
			res_q6 = smlawb(res_q6, buf[b + 1], coef(3));
			res_q6 = smlawb(res_q6, buf[b + 2], coef(5));
			res_q6 = smlawb(res_q6, buf[b + 3], coef(4));
			*out.next().expect("output for 2/3 of the input") = sat16(rshift_round(res_q6, 6));

			let mut res_q6 = smulwb(buf[b + 1], coef(4));
			res_q6 = smlawb(res_q6, buf[b + 2], coef(5));
			res_q6 = smlawb(res_q6, buf[b + 3], coef(3));
			res_q6 = smlawb(res_q6, buf[b + 4], coef(2));
			*out.next().expect("output for 2/3 of the input") = sat16(rshift_round(res_q6, 6));

			b += 3;
			counter -= 3;
		}

		input = &input[n_samples_in..];
		if input.is_empty() {
			break n_samples_in;
		}
		// Carry the end of the filtered signal to the start of the buffer.
		buf.copy_within(n_samples_in..n_samples_in + ORDER_FIR, 0);
	};
	fir_state.copy_from_slice(&buf[n_samples_in..n_samples_in + ORDER_FIR]);
}
