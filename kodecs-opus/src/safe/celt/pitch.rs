//! Pitch search for the prefilter and packet loss concealment, and the correlation kernels it
//! shares with linear prediction, from libopus's celt/pitch.c and celt/pitch.h.
//! Copyright (c) 2007-2008 CSIRO and 2007-2009 Xiph.Org Foundation.

use super::lpc;
use super::math;
use crate::kernels::Isa;

/// Accumulate four correlations of `x[..len]` against `y` at lags 0 to 3, in libopus's
/// unrolled order.
pub(super) fn xcorr_kernel(x: &[f32], y: &[f32], sum: &mut [f32; 4], len: usize) {
	let mut xi = 0;
	let mut yi = 0;
	let next = |pos: &mut usize, data: &[f32]| {
		let value = data[*pos];
		*pos += 1;
		value
	};
	let mut y0 = next(&mut yi, y);
	let mut y1 = next(&mut yi, y);
	let mut y2 = next(&mut yi, y);
	let mut y3 = 0.0;
	let mut j = 0;
	while j + 3 < len {
		let tmp = next(&mut xi, x);
		y3 = next(&mut yi, y);
		sum[0] += tmp * y0;
		sum[1] += tmp * y1;
		sum[2] += tmp * y2;
		sum[3] += tmp * y3;
		let tmp = next(&mut xi, x);
		y0 = next(&mut yi, y);
		sum[0] += tmp * y1;
		sum[1] += tmp * y2;
		sum[2] += tmp * y3;
		sum[3] += tmp * y0;
		let tmp = next(&mut xi, x);
		y1 = next(&mut yi, y);
		sum[0] += tmp * y2;
		sum[1] += tmp * y3;
		sum[2] += tmp * y0;
		sum[3] += tmp * y1;
		let tmp = next(&mut xi, x);
		y2 = next(&mut yi, y);
		sum[0] += tmp * y3;
		sum[1] += tmp * y0;
		sum[2] += tmp * y1;
		sum[3] += tmp * y2;
		j += 4;
	}
	if j < len {
		let tmp = next(&mut xi, x);
		y3 = next(&mut yi, y);
		sum[0] += tmp * y0;
		sum[1] += tmp * y1;
		sum[2] += tmp * y2;
		sum[3] += tmp * y3;
	}
	if j + 1 < len {
		let tmp = next(&mut xi, x);
		y0 = next(&mut yi, y);
		sum[0] += tmp * y1;
		sum[1] += tmp * y2;
		sum[2] += tmp * y3;
		sum[3] += tmp * y0;
	}
	if j + 2 < len {
		let tmp = next(&mut xi, x);
		y1 = next(&mut yi, y);
		sum[0] += tmp * y2;
		sum[1] += tmp * y3;
		sum[2] += tmp * y0;
		sum[3] += tmp * y1;
	}
}

/// The inner product of `x` and the start of `y`.
///
/// Inlined, as [`pitch_xcorr`]'s kernel calls it.
#[inline(always)]
pub(super) fn inner_prod(x: &[f32], y: &[f32]) -> f32 {
	let mut xy = 0.0f32;
	for (&a, &b) in x.iter().zip(y) {
		xy += a * b;
	}
	xy
}

/// Correlate `x` against `y` at lags `0..xcorr.len()`.
///
/// Each lag sums its products in order from the first, as libopus's kernel does, so computing
/// several lags at once, as the wider build vectorizes, changes no result.
pub(in crate::safe) fn pitch_xcorr(x: &[f32], y: &[f32], xcorr: &mut [f32]) {
	Isa::detect().run(pitch_xcorr_lags(x, y, xcorr));
}

/// [`pitch_xcorr`]'s kernel: eight lags at a time, then four, then one.
fn pitch_xcorr_lags<'a>(x: &'a [f32], y: &'a [f32], xcorr: &'a mut [f32]) -> impl FnOnce() + 'a {
	#[inline(always)]
	move || {
		let (eights, rest) = xcorr.as_chunks_mut::<8>();
		for (block, out) in eights.iter_mut().enumerate() {
			*out = lags(x, &y[block * 8..]);
		}
		let first = eights.len() * 8;
		let (fours, rest) = rest.as_chunks_mut::<4>();
		for (block, out) in fours.iter_mut().enumerate() {
			*out = lags(x, &y[first + block * 4..]);
		}
		let first = first + fours.len() * 4;
		for (i, out) in rest.iter_mut().enumerate() {
			*out = inner_prod(x, &y[first + i..first + i + x.len()]);
		}
	}
}

/// The correlations of `x` with `y` at lags `0..LAGS`, each summed in order from the first.
#[inline(always)]
fn lags<const LAGS: usize>(x: &[f32], y: &[f32]) -> [f32; LAGS] {
	let y = &y[..x.len() + LAGS - 1];
	let mut sum = [0.0f32; LAGS];
	for (j, &x) in x.iter().enumerate() {
		let y: &[f32; LAGS] = y[j..j + LAGS].try_into().expect("LAGS samples");
		for (sum, &y) in sum.iter_mut().zip(y) {
			*sum += x * y;
		}
	}
	sum
}

/// The two lags with the best normalized correlation, best first.
fn find_best_pitch(xcorr: &[f32], y: &[f32], len: usize) -> [usize; 2] {
	let mut syy = 1.0f32;
	let mut best_num = [-1.0f32; 2];
	let mut best_den = [0.0f32; 2];
	let mut best_pitch = [0, 1];
	for &v in &y[..len] {
		syy += v * v;
	}
	for (i, &corr) in xcorr.iter().enumerate() {
		if corr > 0.0 {
			// Scaled so squaring neither underflows nor overflows.
			let xcorr16 = corr * 1e-12;
			let num = xcorr16 * xcorr16;
			if num * best_den[1] > best_num[1] * syy {
				if num * best_den[0] > best_num[0] * syy {
					best_num[1] = best_num[0];
					best_den[1] = best_den[0];
					best_pitch[1] = best_pitch[0];
					best_num[0] = num;
					best_den[0] = syy;
					best_pitch[0] = i;
				} else {
					best_num[1] = num;
					best_den[1] = syy;
					best_pitch[1] = i;
				}
			}
		}
		syy += y[i + len] * y[i + len] - y[i] * y[i];
		syy = math::max(1.0, syy);
	}
	best_pitch
}

/// Five-tap FIR filter in place, `x[i] + num[0] * x[i - 1] + ... + num[4] * x[i - 5]` over
/// the input, which starts from silence.
///
/// A kernel: each output reads only the inputs before it, so filtering from the end leaves them
/// in place and lets outputs vectorize, each summed in the order of libopus's.
fn fir5<'a>(x: &'a mut [f32], num: &'a [f32; 5]) -> impl FnOnce() + 'a {
	#[inline(always)]
	move || {
		let filter = |input: f32, mem: [f32; 5]| {
			let mut sum = input;
			for (&n, &m) in num.iter().zip(&mem) {
				sum += n * m;
			}
			sum
		};
		for i in (5..x.len()).rev() {
			x[i] = filter(x[i], [x[i - 1], x[i - 2], x[i - 3], x[i - 4], x[i - 5]]);
		}
		// The silence before the input still adds its zero terms, which can flip a zero's sign.
		for i in (0..x.len().min(5)).rev() {
			let mem = std::array::from_fn(|k| if k < i { x[i - 1 - k] } else { 0.0 });
			x[i] = filter(x[i], mem);
		}
	}
}

/// Downsample the channels of `x` by two into `x_lp`, mixed and whitened by a fourth order
/// predictor with an added zero.
pub(super) fn pitch_downsample(x: &[&[f32]], x_lp: &mut [f32]) {
	const FACTOR: usize = 2;
	const OFFSET: usize = FACTOR / 2;
	let len = x_lp.len();
	for i in 1..len {
		x_lp[i] = 0.25 * x[0][FACTOR * i - OFFSET] + 0.25 * x[0][FACTOR * i + OFFSET] + 0.5 * x[0][FACTOR * i];
	}
	x_lp[0] = 0.25 * x[0][OFFSET] + 0.5 * x[0][0];
	if let Some(x1) = x.get(1) {
		for i in 1..len {
			x_lp[i] += 0.25 * x1[FACTOR * i - OFFSET] + 0.25 * x1[FACTOR * i + OFFSET] + 0.5 * x1[FACTOR * i];
		}
		x_lp[0] += 0.25 * x1[OFFSET] + 0.5 * x1[0];
	}
	let mut ac = [0.0f32; 5];
	lpc::autocorr(x_lp, &mut ac, None);
	// A noise floor of -40 dB.
	ac[0] *= 1.0001;
	// Lag windowing.
	for (i, ac) in ac.iter_mut().enumerate().skip(1) {
		*ac -= *ac * (0.008 * i as f32) * (0.008 * i as f32);
	}
	let mut lpc = [0.0f32; 4];
	lpc::lpc(&mut lpc, &ac);
	let mut tmp = 1.0f32;
	for lpc in &mut lpc {
		tmp *= 0.9;
		*lpc *= tmp;
	}
	// Add a zero.
	let c1 = 0.8f32;
	let lpc2 = [
		lpc[0] + 0.8,
		lpc[1] + c1 * lpc[0],
		lpc[2] + c1 * lpc[1],
		lpc[3] + c1 * lpc[2],
		c1 * lpc[3],
	];
	Isa::detect().run(fir5(x_lp, &lpc2));
}

/// The pitch period, in samples of `x_lp`'s rate times two, at which `y` best matches `x_lp`,
/// searched up to `max_pitch`.
pub(super) fn pitch_search(x_lp: &[f32], y: &[f32], len: usize, max_pitch: usize) -> usize {
	const MAX_LEN: usize = super::DECODE_BUFFER_SIZE;
	let lag = len + max_pitch;
	let mut x_lp4 = [0.0f32; MAX_LEN >> 2];
	let mut y_lp4 = [0.0f32; MAX_LEN >> 2];
	let mut xcorr = [0.0f32; super::MAX_PERIOD >> 1];
	let x_lp4 = &mut x_lp4[..len >> 2];
	let y_lp4 = &mut y_lp4[..lag >> 2];
	let xcorr = &mut xcorr[..max_pitch >> 1];
	// Downsample by 2 again.
	for (j, v) in x_lp4.iter_mut().enumerate() {
		*v = x_lp[2 * j];
	}
	for (j, v) in y_lp4.iter_mut().enumerate() {
		*v = y[2 * j];
	}

	// Coarse search with 4x decimation.
	pitch_xcorr(x_lp4, y_lp4, &mut xcorr[..max_pitch >> 2]);
	let best_pitch = find_best_pitch(&xcorr[..max_pitch >> 2], y_lp4, len >> 2);

	// Finer search with 2x decimation.
	for (i, corr) in xcorr.iter_mut().enumerate() {
		*corr = 0.0;
		if i.abs_diff(2 * best_pitch[0]) > 2 && i.abs_diff(2 * best_pitch[1]) > 2 {
			continue;
		}
		let sum = inner_prod(&x_lp[..len >> 1], &y[i..]);
		*corr = math::max(-1.0, sum);
	}
	let best_pitch = find_best_pitch(xcorr, y, len >> 1);

	// Refine by pseudo-interpolation.
	let offset = if best_pitch[0] > 0 && best_pitch[0] < (max_pitch >> 1) - 1 {
		let a = xcorr[best_pitch[0] - 1];
		let b = xcorr[best_pitch[0]];
		let c = xcorr[best_pitch[0] + 1];
		if c - a > 0.7 * (b - a) {
			1
		} else if a - c > 0.7 * (b - c) {
			-1
		} else {
			0
		}
	} else {
		0
	};
	(2 * best_pitch[0] as isize - offset) as usize
}

/// The normalized correlation of a lag with energy `yy` against a signal with energy `xx`.
fn compute_pitch_gain(xy: f32, xx: f32, yy: f32) -> f32 {
	xy / math::sqrt(1.0 + xx * yy)
}

/// Refine the pitch period `t0` that `pitch_search` found, checking whether a submultiple
/// of it correlates almost as well, as when the search locked onto a multiple of the true
/// period. `x` holds `max_period` samples of history and then `n` of the frame, all at half
/// rate; periods are at full rate. Returns the period and its gain.
pub(super) fn remove_doubling(
	x: &[f32],
	max_period: usize,
	min_period: usize,
	n: usize,
	t0: usize,
	prev_period: usize,
	prev_gain: f32,
) -> (usize, f32) {
	const SECOND_CHECK: [usize; 16] = [0, 0, 3, 2, 3, 2, 5, 2, 3, 2, 3, 2, 5, 2, 3, 2];
	let min_period0 = min_period;
	let max_period = max_period / 2;
	let min_period = min_period / 2;
	let prev_period = prev_period / 2;
	let n = n / 2;
	let t0 = (t0 / 2).min(max_period - 1);
	// The frame starts at `base`, delayed by up to `max_period` before it.
	let base = max_period;

	// Every lag the search below correlates depends on t0 alone, so correlate them all in one
	// pass: the frame with itself, t0, then each k's t1 and t1b until t1 falls below the
	// minimum.
	let mut delays = [0; 2 + 2 * SECOND_CHECK.len()];
	delays[1] = t0;
	let mut count = 2;
	for (k, &second_check) in SECOND_CHECK.iter().enumerate().skip(2) {
		let t1 = (2 * t0 + k) / (2 * k);
		if t1 < min_period {
			break;
		}
		let t1b = if k == 2 {
			if t1 + t0 > max_period { t0 } else { t0 + t1 }
		} else {
			(2 * second_check * t0 + k) / (2 * k)
		};
		delays[count] = t1;
		delays[count + 1] = t1b;
		count += 2;
	}
	let mut corrs = [0.0f32; 2 + 2 * SECOND_CHECK.len()];
	Isa::detect().run(correlate_delays(x, base, n, &delays[..count], &mut corrs[..count]));
	let xx = corrs[0];
	let xy = corrs[1];
	let mut yy_lookup = [0.0f32; super::MAX_PERIOD / 2 + 1];
	yy_lookup[0] = xx;
	let mut yy = xx;
	for i in 1..=max_period {
		yy = yy + x[base - i] * x[base - i] - x[base + n - i] * x[base + n - i];
		yy_lookup[i] = math::max(0.0, yy);
	}
	let yy = yy_lookup[t0];
	let mut best_xy = xy;
	let mut best_yy = yy;
	let g0 = compute_pitch_gain(xy, xx, yy);
	let mut g = g0;
	let mut t = t0;
	// Look for any pitch at t0/k.
	for (pair, k) in (2..count).step_by(2).zip(2..) {
		let (t1, t1b) = (delays[pair], delays[pair + 1]);
		let xy = 0.5 * (corrs[pair] + corrs[pair + 1]);
		let yy = 0.5 * (yy_lookup[t1] + yy_lookup[t1b]);
		let g1 = compute_pitch_gain(xy, xx, yy);
		let cont = if t1.abs_diff(prev_period) <= 1 {
			prev_gain
		} else if t1.abs_diff(prev_period) <= 2 && 5 * k * k < t0 {
			0.5 * prev_gain
		} else {
			0.0
		};
		// Bias against very short periods, which short-term correlation fakes.
		let thresh = if t1 < 3 * min_period {
			math::max(0.4, 0.85 * g0 - cont)
		} else if t1 < 2 * min_period {
			math::max(0.5, 0.9 * g0 - cont)
		} else {
			math::max(0.3, 0.7 * g0 - cont)
		};
		if g1 > thresh {
			best_xy = xy;
			best_yy = yy;
			t = t1;
			g = g1;
		}
	}
	let best_xy = math::max(0.0, best_xy);
	let mut pg = if best_yy <= best_xy {
		1.0
	} else {
		best_xy / (best_yy + 1.0)
	};

	let mut xcorr = [0.0f32; 3];
	Isa::detect().run(correlate_delays(x, base, n, &[t - 1, t, t + 1], &mut xcorr));
	let offset = if xcorr[2] - xcorr[0] > 0.7 * (xcorr[1] - xcorr[0]) {
		1
	} else if xcorr[0] - xcorr[2] > 0.7 * (xcorr[1] - xcorr[2]) {
		-1
	} else {
		0
	};
	if pg > g {
		pg = g;
	}
	let period = (2 * t).saturating_add_signed(offset).max(min_period0);
	(period, pg)
}

/// Correlate the `n` samples of `x` from `base` with themselves delayed by each of `delays`,
/// into `out`.
///
/// A kernel: it correlates eight delays at once, each summed in order from the first sample as
/// [`inner_prod`] does, so batching them changes no result.
fn correlate_delays<'a>(
	x: &'a [f32],
	base: usize,
	n: usize,
	delays: &'a [usize],
	out: &'a mut [f32],
) -> impl FnOnce() + 'a {
	#[inline(always)]
	move || {
		const LANES: usize = 8;
		let frame = &x[base..base + n];
		for (delays, out) in delays.chunks(LANES).zip(out.chunks_mut(LANES)) {
			// Spare lanes repeat the first delay, and their sums go unused.
			let lanes: [&[f32]; LANES] = std::array::from_fn(|lane| {
				let delay = delays.get(lane).copied().unwrap_or(delays[0]);
				&x[base - delay..base - delay + n]
			});
			let mut sum = [0.0f32; LANES];
			for (j, &f) in frame.iter().enumerate() {
				for (sum, lane) in sum.iter_mut().zip(&lanes) {
					*sum += f * lane[j];
				}
			}
			out.copy_from_slice(&sum[..out.len()]);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::kernels::noise;

	/// The pitch correlation's kernel, run with the CPU's SIMD, correlates bit for bit as its
	/// scalar twin does, at lag counts that leave each block size a remainder. On a CPU without
	/// SIMD that kernels use, both run the twin.
	#[test]
	fn xcorr_kernel_matches_scalar() {
		for (len, lags) in [(1, 1), (7, 3), (24, 13), (240, 97), (480, 256)] {
			let x = noise(len, len as u32);
			let y = noise(len + lags, lags as u32);
			let run = |isa: Isa| {
				let mut xcorr = vec![0.0f32; lags];
				isa.run(pitch_xcorr_lags(&x, &y, &mut xcorr));
				xcorr.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
			};
			assert_eq!(run(Isa::BASELINE), run(Isa::detect()), "len {len} lags {lags}");
		}
	}

	/// The FIR kernel filters as libopus's loop does, carrying the last inputs forward, bit for
	/// bit and with either instruction set, zeros' signs included.
	#[test]
	fn fir5_matches_reference() {
		let num = [0.7, -0.3, 0.2, -0.1, 0.05];
		for len in [0, 1, 4, 5, 6, 13, 992] {
			let mut x = noise(len, len as u32 + 1);
			// Negative zeros, which a skipped zero term would turn positive.
			for v in x.iter_mut().step_by(7) {
				*v = -0.0;
			}
			let mut expected = x.clone();
			let mut mem = [0.0f32; 5];
			for v in &mut expected {
				let mut sum = *v;
				for (&n, &m) in num.iter().zip(&mem) {
					sum += n * m;
				}
				mem.copy_within(..4, 1);
				mem[0] = *v;
				*v = sum;
			}
			let bits = |v: &[f32]| v.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
			for isa in [Isa::BASELINE, Isa::detect()] {
				let mut got = x.clone();
				isa.run(fir5(&mut got, &num));
				assert_eq!(bits(&got), bits(&expected), "len {len} {isa:?}");
			}
		}
	}

	/// Batched delays correlate bit for bit as one inner product each does, with either
	/// instruction set, at counts that leave spare lanes.
	#[test]
	fn correlate_delays_matches_inner_prod() {
		let (base, n) = (512, 480);
		let x = noise(base + n, 3);
		for count in [1, 3, 8, 9, 30] {
			let delays: Vec<usize> = (0..count).map(|i| (i * 37 + 5) % base).collect();
			let expected: Vec<u32> = delays
				.iter()
				.map(|&d| inner_prod(&x[base..base + n], &x[base - d..]).to_bits())
				.collect();
			for isa in [Isa::BASELINE, Isa::detect()] {
				let mut out = vec![0.0f32; count];
				isa.run(correlate_delays(&x, base, n, &delays, &mut out));
				let got: Vec<u32> = out.iter().map(|v| v.to_bits()).collect();
				assert_eq!(got, expected, "count {count} {isa:?}");
			}
		}
	}
}
