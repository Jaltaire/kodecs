//! Pyramid vector quantization and spreading, from libopus's celt/vq.c.
//! Copyright (c) 2007-2008 CSIRO and 2007-2009 Xiph.Org Foundation.

use super::cwrs;
use super::math;
use super::pitch::inner_prod;
use super::{MAX_LM, SPREAD_NONE};
use crate::kernels::Isa;
use crate::safe::range;

/// The widest band a codebook codes, band 20 at 20 ms.
const MAX_N: usize = 22 << MAX_LM;

/// Rotate pairs `stride` apart by the angle whose cosine and sine are `c` and `s`, forward
/// then back, as one spreading pass.
fn exp_rotation1(x: &mut [f32], stride: usize, c: f32, s: f32) {
	let len = x.len();
	let ms = -s;
	for i in 0..len.saturating_sub(stride) {
		let x1 = x[i];
		let x2 = x[i + stride];
		x[i + stride] = c * x2 + s * x1;
		x[i] = c * x1 + ms * x2;
	}
	if len < 2 * stride + 1 {
		return;
	}
	for i in (0..=len - 2 * stride - 1).rev() {
		let x1 = x[i];
		let x2 = x[i + stride];
		x[i + stride] = c * x2 + s * x1;
		x[i] = c * x1 + ms * x2;
	}
}

/// Spread (or with `dir` negative, unspread) the energy of `k` pulses across `x`'s `stride`
/// interleaved blocks.
pub(super) fn exp_rotation(x: &mut [f32], dir: i32, stride: usize, k: usize, spread: usize) {
	const SPREAD_FACTOR: [usize; 3] = [15, 10, 5];
	let len = x.len();
	if 2 * k >= len || spread == SPREAD_NONE {
		return;
	}
	let factor = SPREAD_FACTOR[spread - 1];
	let gain = (1.0 * len as f32) / (len + factor * k) as f32;
	let theta = 0.5 * (gain * gain);
	let c = math::cos_norm(theta);
	// sin(theta)
	let s = math::cos_norm(1.0 - theta);

	let mut stride2 = 0;
	if len >= 8 * stride {
		stride2 = 1;
		// sqrt(len/stride) with rounding: increment while (stride2+0.5)^2 < len/stride.
		while (stride2 * stride2 + stride2) * stride + (stride >> 2) < len {
			stride2 += 1;
		}
	}
	let block = len / stride;
	for x in x.chunks_exact_mut(block).take(stride) {
		if dir < 0 {
			if stride2 != 0 {
				exp_rotation1(x, stride2, s, c);
			}
			exp_rotation1(x, 1, c, s);
		} else {
			exp_rotation1(x, 1, c, -s);
			if stride2 != 0 {
				exp_rotation1(x, stride2, s, -c);
			}
		}
	}
}

/// Which of `b` interleaved blocks hold a pulse.
fn extract_collapse_mask(iy: &[i32], b: usize) -> u32 {
	if b <= 1 {
		return 1;
	}
	let n0 = iy.len() / b;
	let mut mask = 0;
	for (i, block) in iy.chunks_exact(n0).take(b).enumerate() {
		let any = block.iter().fold(0, |acc, &v| acc | v);
		mask |= u32::from(any != 0) << i;
	}
	mask
}

/// Decode `k` pulses into `x` with unit norm scaled by `gain`, returning the collapse mask of
/// its `b` blocks.
pub(super) fn alg_unquant(
	x: &mut [f32],
	k: usize,
	spread: usize,
	b: usize,
	dec: &mut range::Decoder,
	gain: f32,
) -> u32 {
	let mut iy = [0i32; MAX_N];
	let iy = &mut iy[..x.len()];
	let ryy = cwrs::decode_pulses(iy, k, dec);
	normalise_residual(iy, x, ryy, gain);
	exp_rotation(x, -1, b, k, spread);
	extract_collapse_mask(iy, b)
}

/// Encode `x` as its nearest codeword of `k` pulses, returning the collapse mask of its `b`
/// blocks. With `resynth`, `x` becomes the decoded codeword scaled to `gain`, as the decoder
/// sees it.
pub(super) fn alg_quant(
	x: &mut [f32],
	k: usize,
	spread: usize,
	b: usize,
	enc: &mut range::Encoder,
	gain: f32,
	resynth: bool,
) -> u32 {
	assert!(k > 0 && x.len() > 1, "a codeword needs a pulse and two dimensions");
	let mut iy = [0i32; MAX_N];
	let iy = &mut iy[..x.len()];
	exp_rotation(x, 1, b, k, spread);
	let yy = pvq_search(x, iy, k);
	let collapse_mask = extract_collapse_mask(iy, b);
	cwrs::encode_pulses(iy, k, enc);
	if resynth {
		normalise_residual(iy, x, yy, gain);
		exp_rotation(x, -1, b, k, spread);
	}
	collapse_mask
}

/// Scale the integer codeword `iy`, of squared norm `ryy`, into `x` with norm `gain`.
fn normalise_residual(iy: &[i32], x: &mut [f32], ryy: f32, gain: f32) {
	let g = math::rsqrt(ryy) * gain;
	for (x, &y) in x.iter_mut().zip(iy) {
		*x = y as f32 * g;
	}
}

/// Find the codeword of `k` pulses in `iy` nearest `x` in angle, returning its squared norm.
/// `x` is left holding its absolute values.
pub(super) fn pvq_search(x: &mut [f32], iy: &mut [i32], k: usize) -> f32 {
	const EPSILON: f32 = 1e-15;
	let n = x.len();
	let mut y = [0.0f32; MAX_N];
	let mut signx = [false; MAX_N];
	// Get rid of the sign.
	for j in 0..n {
		signx[j] = x[j] < 0.0;
		x[j] = x[j].abs();
		iy[j] = 0;
	}
	let mut xy = 0.0f32;
	let mut yy = 0.0f32;
	let mut pulses_left = k as i32;

	// Pre-search by projecting onto the pyramid.
	if k > n >> 1 {
		let mut sum = 0.0f32;
		for &x in &x[..n] {
			sum += x;
		}
		// Written as libopus does so infinities and NaNs (64 approximating infinity) also
		// fall back to a single pulse at 0 rather than allocating too many.
		if !(sum > EPSILON && sum < 64.0) {
			x[0] = 1.0;
			x[1..].fill(0.0);
			sum = 1.0;
		}
		// K plus less than one can never yield more than K pulses.
		let rcp = (k as f32 + 0.8) * (1.0 / sum);
		for j in 0..n {
			iy[j] = math::floor_int(rcp * x[j]);
			y[j] = iy[j] as f32;
			yy += y[j] * y[j];
			xy += x[j] * y[j];
			y[j] *= 2.0;
			pulses_left -= iy[j];
		}
	}
	debug_assert!(pulses_left >= 0);

	// This should never happen, but just in case (as on silence) fill the first bin.
	if pulses_left > n as i32 + 3 {
		let tmp = pulses_left as f32;
		yy += tmp * tmp;
		yy += tmp * y[0];
		iy[0] += pulses_left;
		pulses_left = 0;
	}

	let yy = Isa::detect().run(place_pulses(&x[..n], &mut y[..n], iy, xy, yy, pulses_left));

	// Put the original sign back, without a branch on each sign.
	for (iy, &negative) in iy.iter_mut().zip(&signx) {
		let flip = -i32::from(negative);
		*iy = (*iy ^ flip) - flip;
	}
	yy
}

/// Add `pulses` pulses to the codeword `iy`, one at a time where each most improves its
/// correlation `xy` with `x` against its energy `yy`, returning the final energy. `y` holds twice
/// each pulse.
///
/// A kernel: each pulse's search tests blocks of positions at once against the best so far, and
/// scans a block in order only when one beats it, so it picks what the scan in order does.
fn place_pulses<'a>(
	x: &'a [f32],
	y: &'a mut [f32],
	iy: &'a mut [i32],
	mut xy: f32,
	mut yy: f32,
	pulses: i32,
) -> impl FnOnce() -> f32 + 'a {
	#[inline(always)]
	move || {
		/// Positions tested at once.
		const LANES: usize = 8;
		for _ in 0..pulses {
			// The squared magnitude term gets added anyway, so add it outside the loop.
			yy += 1.0;
			// Maximize Rxy/sqrt(Ryy), comparing without division.
			let score = |x: f32, y: f32| {
				let rxy = xy + x;
				(rxy * rxy, yy + y)
			};
			let (mut best_num, mut best_den) = score(x[0], y[0]);
			let mut best_id = 0;
			let mut start = 1;
			while start < x.len() {
				let end = (start + LANES).min(x.len());
				// A block where no position beats the best so far leaves it as the scan in order
				// does.
				if let (Ok(xs), Ok(ys)) = (
					<&[f32; LANES]>::try_from(&x[start..end]),
					<&[f32; LANES]>::try_from(&y[start..end]),
				) {
					let mut beats = false;
					for (&x, &y) in xs.iter().zip(ys) {
						let (num, den) = score(x, y);
						beats |= best_den * num > den * best_num;
					}
					if !beats {
						start = end;
						continue;
					}
				}
				for j in start..end {
					let (num, den) = score(x[j], y[j]);
					if best_den * num > den * best_num {
						best_den = den;
						best_num = num;
						best_id = j;
					}
				}
				start = end;
			}
			xy += x[best_id];
			yy += y[best_id];
			y[best_id] += 2.0;
			iy[best_id] += 1;
		}
		yy
	}
}

/// The angle between the mid and side of `x` and `y` (or between `x` and `y` themselves when
/// not `stereo`), with a quarter turn at 2^30.
pub(super) fn stereo_itheta(x: &[f32], y: &[f32], stereo: bool) -> i32 {
	let (emid, eside) = if stereo {
		let mut emid = 0.0f32;
		let mut eside = 0.0f32;
		for (&x, &y) in x.iter().zip(y) {
			let m = x + y;
			let s = x - y;
			emid += m * m;
			eside += s * s;
		}
		(emid, eside)
	} else {
		(inner_prod(x, x), inner_prod(y, y))
	};
	let mid = math::sqrt(emid);
	let side = math::sqrt(eside);
	math::floor_int(0.5 + 65536.0 * 16384.0 * math::atan2p_norm(side, mid))
}

/// Scale `x` to norm `gain`.
pub(super) fn renormalise(x: &mut [f32], gain: f32) {
	let e = 1e-15 + inner_prod(x, x);
	let g = math::rsqrt(e) * gain;
	for x in x {
		*x *= g;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::kernels::noise;

	/// The pulse search's kernel, run with the CPU's SIMD, places pulses bit for bit as its
	/// scalar twin does, ties included. On a CPU without SIMD that kernels use, both run the twin.
	#[test]
	fn pulse_kernel_matches_scalar() {
		for (n, k, seed) in [
			(2, 1, 1),
			(5, 4, 2),
			(8, 8, 3),
			(9, 20, 4),
			(16, 3, 5),
			(64, 5, 6),
			(176, 40, 7),
		] {
			let noisy: Vec<f32> = noise(n, seed).iter().map(|x| x.abs()).collect();
			for x in [noisy, vec![0.25; n]] {
				let run = |isa: Isa| {
					let mut y = vec![0.0f32; n];
					let mut iy = vec![0i32; n];
					let yy = isa.run(place_pulses(&x, &mut y, &mut iy, 0.0, 0.0, k));
					(yy.to_bits(), y.iter().map(|y| y.to_bits()).collect::<Vec<_>>(), iy)
				};
				assert_eq!(run(Isa::BASELINE), run(Isa::detect()), "n {n} k {k}");
			}
		}
	}
}
