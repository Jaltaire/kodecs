//! Coding the normalized spectrum band by band, and measuring and restoring its energy, from
//! libopus's celt/bands.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2009 Xiph.Org Foundation, and 2008-2009 Gregory
//! Maxwell.

use std::f32::consts::{FRAC_1_SQRT_2, SQRT_2};

use super::coder::{Coder, Snapshot};
use super::energy::E_MEANS;
use super::math;
use super::pitch::inner_prod;
use super::rate::{self, Allocation};
use super::tables::{EBANDS, LOG_N};
use super::vq;
use super::{BANDS, MAX_FRAME_BYTES, SHORT_MDCT_SIZE, SPREAD_AGGRESSIVE, SPREAD_LIGHT, SPREAD_NONE, SPREAD_NORMAL};
use crate::safe::range::{self, BIT_RESOLUTION};

const BITRES: i32 = BIT_RESOLUTION as i32;
const QTHETA_OFFSET: i32 = 4;
const QTHETA_OFFSET_TWOPHASE: i32 = 16;
/// The widest band, band 20 at 20 ms.
const MAX_BAND: usize = 22 << super::MAX_LM;
/// Folding memory per channel: every band but the last, at 20 ms.
const MAX_NORM: usize = (EBANDS[BANDS - 1] as usize) << super::MAX_LM;
/// Below this band energy, a stereo band codes as the louder channel alone.
const MIN_STEREO_ENERGY: f32 = 1e-10;

/// The bin where band `band` starts, at `m` blocks per frame.
fn band_start(band: usize, m: usize) -> usize {
	m * EBANDS[band] as usize
}

/// Each band's amplitude (the square root of its energy) in the `channels` spectra of `freq`,
/// for bands below `end`.
pub(super) fn compute_band_energies(
	freq: &[f32],
	band_e: &mut [f32; 2 * BANDS],
	end: usize,
	channels: usize,
	lm: usize,
) {
	let n = SHORT_MDCT_SIZE << lm;
	for c in 0..channels {
		for i in 0..end {
			let bins = &freq[c * n + band_start(i, 1 << lm)..c * n + band_start(i + 1, 1 << lm)];
			let sum = 1e-27 + inner_prod(bins, bins);
			band_e[i + c * BANDS] = math::sqrt(sum);
		}
	}
}

/// Scale each band of `freq` below `end` to unit energy, into `x`.
pub(super) fn normalise_bands(
	freq: &[f32],
	x: &mut [f32],
	band_e: &[f32; 2 * BANDS],
	end: usize,
	channels: usize,
	m: usize,
) {
	let n = m * SHORT_MDCT_SIZE;
	for c in 0..channels {
		for i in 0..end {
			let g = 1.0 / (1e-27 + band_e[i + c * BANDS]);
			let bins = c * n + band_start(i, m)..c * n + band_start(i + 1, m);
			for (x, &f) in x[bins.clone()].iter_mut().zip(&freq[bins]) {
				*x = f * g;
			}
		}
	}
}

/// Restore each band of the normalized spectrum `x` to the energy `log_e` codes, into
/// `freq`, zeroing bins past the band limit and the downsampled bandwidth.
#[expect(
	clippy::too_many_arguments,
	reason = "mirrors libopus's denormalise_bands, called for each synthesis layout"
)]
pub(super) fn denormalise(
	x: &[f32],
	freq: &mut [f32],
	log_e: &[f32],
	mut start: usize,
	mut end: usize,
	m: usize,
	downsample: usize,
	silence: bool,
) {
	let n = m * SHORT_MDCT_SIZE;
	let mut bound = band_start(end, m);
	if downsample != 1 {
		bound = bound.min(n / downsample);
	}
	if silence {
		bound = 0;
		start = 0;
		end = 0;
	}
	let first = band_start(start, m);
	freq[..first].fill(0.0);
	for i in start..end {
		let lg = log_e[i] + E_MEANS[i];
		let g = math::exp2(math::min(32.0, lg));
		let bins = band_start(i, m)..band_start(i + 1, m);
		for (f, &x) in freq[bins.clone()].iter_mut().zip(&x[bins]) {
			*f = x * g;
		}
	}
	freq[bound..n].fill(0.0);
}

/// The encoder's spreading decision state, carried between frames.
pub(super) struct Spreading {
	/// A recursive average of how peaky the bands are, in Q8.
	pub average: i32,
	/// A recursive average of the high bands' peakiness, steering the tapset.
	pub hf_average: i32,
	/// The comb filter tapset chosen from `hf_average`.
	pub tapset: usize,
}

/// Choose how much to spread the pulses of the normalized spectrum `x`, from how peaky its
/// bands are, weighted by `spread_weight`. With `update_hf`, also update the tapset.
#[expect(
	clippy::too_many_arguments,
	reason = "mirrors libopus's spreading_decision, which the encoder calls once"
)]
pub(super) fn spreading_decision(
	x: &[f32],
	state: &mut Spreading,
	last_decision: usize,
	update_hf: bool,
	end: usize,
	channels: usize,
	m: usize,
	spread_weight: &[i32; BANDS],
) -> usize {
	let n0 = m * SHORT_MDCT_SIZE;
	if m * rate::band_width(end - 1) as usize <= 8 {
		return SPREAD_NONE;
	}
	let mut sum = 0;
	let mut nb_bands = 0;
	let mut hf_sum = 0;
	for c in 0..channels {
		for i in 0..end {
			let n = m * rate::band_width(i) as usize;
			if n <= 8 {
				continue;
			}
			let x = &x[c * n0 + band_start(i, m)..][..n];
			// A rough CDF of |x[j]|.
			let mut tcount = [0; 3];
			for &v in x {
				let x2n = v * v * n as f32;
				tcount[0] += i32::from(x2n < 0.25);
				tcount[1] += i32::from(x2n < 0.0625);
				tcount[2] += i32::from(x2n < 0.015625);
			}
			// Only the last four bands, 8 kHz and up, steer the tapset.
			if i > BANDS - 4 {
				hf_sum += udiv(32 * (tcount[1] + tcount[0]), n as i32);
			}
			let n = n as i32;
			let tmp = i32::from(2 * tcount[2] >= n) + i32::from(2 * tcount[1] >= n) + i32::from(2 * tcount[0] >= n);
			sum += tmp * spread_weight[i];
			nb_bands += spread_weight[i];
		}
	}

	if update_hf {
		if hf_sum != 0 {
			hf_sum = udiv(hf_sum, channels as i32 * (4 - BANDS as i32 + end as i32));
		}
		state.hf_average = (state.hf_average + hf_sum) >> 1;
		hf_sum = state.hf_average;
		match state.tapset {
			2 => hf_sum += 4,
			0 => hf_sum -= 4,
			_ => {}
		}
		state.tapset = match hf_sum {
			23.. => 2,
			19.. => 1,
			_ => 0,
		};
	}
	assert!(nb_bands > 0, "every coded band has a spreading weight");
	let sum = udiv(sum << 8, nb_bands);
	// Recursive averaging.
	let sum = (sum + state.average) >> 1;
	state.average = sum;
	// Hysteresis.
	let sum = (3 * sum + (((3 - last_decision as i32) << 7) + 64) + 2) >> 2;
	if sum < 80 {
		SPREAD_AGGRESSIVE
	} else if sum < 256 {
		SPREAD_NORMAL
	} else if sum < 384 {
		SPREAD_LIGHT
	} else {
		SPREAD_NONE
	}
}

/// libopus's `celt_udiv`: unsigned division of values it treats as unsigned.
fn udiv(n: i32, d: i32) -> i32 {
	(n as u32 / d as u32) as i32
}

/// The stereo spectrum's two channels.
pub(super) struct Channels<'a> {
	pub x: &'a mut [f32],
	pub y: Option<&'a mut [f32]>,
}

/// Fill short blocks that received no pulses with noise at the energy they had, so a
/// transient never collapses to silence.
#[expect(
	clippy::too_many_arguments,
	reason = "mirrors libopus's anti_collapse, which the decoder calls once"
)]
pub(super) fn anti_collapse(
	spectrum: &mut [f32],
	collapse_masks: &[u8; 2 * BANDS],
	lm: usize,
	channels: usize,
	size: usize,
	range: std::ops::Range<usize>,
	log_e: &[f32; 2 * BANDS],
	prev1_log_e: &[f32; 2 * BANDS],
	prev2_log_e: &[f32; 2 * BANDS],
	pulses: &[i32; BANDS],
	mut seed: u32,
) {
	for i in range {
		let n0 = rate::band_width(i) as usize;
		// Depth in eighth bits.
		let depth = ((1 + pulses[i]) as u32 / n0 as u32) >> lm;
		let thresh = 0.5 * math::exp2(-0.125 * depth as f32);
		let sqrt_1 = math::rsqrt((n0 << lm) as f32);
		for c in 0..channels {
			let mut prev1 = prev1_log_e[c * BANDS + i];
			let mut prev2 = prev2_log_e[c * BANDS + i];
			if channels == 1 {
				prev1 = math::max(prev1, prev1_log_e[BANDS + i]);
				prev2 = math::max(prev2, prev2_log_e[BANDS + i]);
			}
			let ediff = math::max(0.0, log_e[c * BANDS + i] - math::min(prev1, prev2));
			// Short blocks have less energy than long ones, by 2 or 2*sqrt(2) for LM 3.
			let mut r = 2.0 * math::exp2(-ediff);
			if lm == 3 {
				r *= SQRT_2;
			}
			r = math::min(thresh, r);
			r *= sqrt_1;
			let start = c * size + ((EBANDS[i] as usize) << lm);
			let x = &mut spectrum[start..start + (n0 << lm)];
			let mut renormalize = false;
			for k in 0..1 << lm {
				if collapse_masks[i * channels + c] & 1 << k == 0 {
					for j in 0..n0 {
						seed = math::lcg_rand(seed);
						x[(j << lm) + k] = if seed & 0x8000 != 0 { r } else { -r };
					}
					renormalize = true;
				}
			}
			if renormalize {
				vq::renormalise(x, 1.0);
			}
		}
	}
}

/// The per-frame state shared by every band's coding.
struct Ctx<'d, 'a> {
	coder: Coder<'d, 'a>,
	/// The encoder's band amplitudes; none when decoding.
	band_e: Option<&'d [f32; 2 * BANDS]>,
	/// Whether to reconstruct the decoded spectrum, as the decoder and the encoder's theta
	/// search need.
	resynth: bool,
	band: usize,
	intensity: usize,
	spread: usize,
	tf_change: i32,
	remaining_bits: i32,
	seed: u32,
	disable_inv: bool,
	/// Which way the encoder rounds a stereo angle: down (-1), up (1), or to nearest (0).
	theta_round: i32,
	/// Keep a mono split from coding noise into a silent half, for transients' first band.
	avoid_split_noise: bool,
}

/// The coded split of a band into two halves.
struct Split {
	inv: bool,
	imid: i32,
	iside: i32,
	delta: i32,
	itheta: i32,
	qalloc: i32,
}

/// The number of angle steps a split of `n` bins with `b` eighth bits can code.
fn compute_qn(n: i32, b: i32, offset: i32, pulse_cap: i32, stereo: bool) -> i32 {
	const EXP2_TABLE8: [i16; 8] = [16384, 17866, 19483, 21247, 23170, 25267, 27554, 30048];
	let mut n2 = 2 * n - 1;
	if stereo && n == 2 {
		n2 -= 1;
	}
	// The upper limit leaves a stereo split at itheta 16384 enough bits for one pulse in the
	// side, which would otherwise collapse since it is never folded.
	let qb = (b + n2 * offset) / n2;
	let qb = (b - pulse_cap - (4 << BITRES)).min(qb);
	let qb = (8 << BITRES).min(qb);
	if qb < (1 << BITRES >> 1) {
		1
	} else {
		let qn = i32::from(EXP2_TABLE8[(qb & 0x7) as usize]) >> (14 - (qb >> BITRES));
		(qn + 1) >> 1 << 1
	}
}

/// The weights balancing two channels' normalized distortion: their amplitudes, made a bit
/// more conservative.
fn channel_weights(ex: f32, ey: f32) -> [f32; 2] {
	let min_e = math::min(ex, ey);
	[ex + min_e / 3.0, ey + min_e / 3.0]
}

/// Mix `y` into `x` as one channel at the two channels' relative amplitudes.
fn intensity_stereo(x: &mut [f32], y: &[f32], band_e: &[f32; 2 * BANDS], band: usize) {
	const EPSILON: f32 = 1e-15;
	let left = band_e[band];
	let right = band_e[band + BANDS];
	let norm = EPSILON + math::sqrt(EPSILON + left * left + right * right);
	let a1 = left / norm;
	let a2 = right / norm;
	for (x, &y) in x.iter_mut().zip(y) {
		*x = a1 * *x + a2 * y;
	}
}

/// Rotate left and right into mid and side.
fn stereo_split(x: &mut [f32], y: &mut [f32]) {
	for (x, y) in x.iter_mut().zip(y.iter_mut()) {
		let l = FRAC_1_SQRT_2 * *x;
		let r = FRAC_1_SQRT_2 * *y;
		*x = l + r;
		*y = r - l;
	}
}

impl Ctx<'_, '_> {
	/// Code the angle splitting `n` bins between `x` and `y` (mid and side, or two halves),
	/// spending from `b`. Encoding measures it from `x` and `y`, and for stereo leaves them as
	/// mid and side.
	#[expect(
		clippy::too_many_arguments,
		reason = "mirrors libopus's compute_theta, shared by mono splits and stereo"
	)]
	fn compute_theta(
		&mut self,
		x: &mut [f32],
		y: &mut [f32],
		b: &mut i32,
		blocks: usize,
		b0: usize,
		lm: i32,
		stereo: bool,
		fill: &mut u32,
	) -> Split {
		let n = x.len();
		let n_i = n as i32;
		let pulse_cap = i32::from(LOG_N[self.band]) + lm * (1 << BITRES);
		let offset = (pulse_cap >> 1)
			- if stereo && n == 2 {
				QTHETA_OFFSET_TWOPHASE
			} else {
				QTHETA_OFFSET
			};
		let mut qn = compute_qn(n_i, *b, offset, pulse_cap, stereo);
		if stereo && self.band >= self.intensity {
			qn = 1;
		}
		let encoding = self.coder.encoding();
		// The arctangent of the side over the mid, which with both normalized and orthogonal
		// is all it takes to rescale them.
		let mut itheta = if encoding {
			vq::stereo_itheta(x, y, stereo) >> 16
		} else {
			0
		};
		let tell = self.coder.tell_frac() as i32;
		let mut inv = false;
		if qn != 1 {
			if encoding {
				itheta = self.quantize_theta(itheta, qn, n_i, *b, stereo);
			}
			// A uniform distribution for the time split, a step for stereo, and a triangle
			// for the rest.
			if stereo && n > 2 {
				// Probability 3 up to itheta 8192, 1 after.
				let p0 = 3;
				let x0 = qn / 2;
				let ft = p0 * (x0 + 1) + x0;
				let bounds = |x: i32| {
					if x <= x0 {
						(p0 * x)..(p0 * (x + 1))
					} else {
						((x - 1 - x0) + (x0 + 1) * p0)..((x - x0) + (x0 + 1) * p0)
					}
				};
				match &mut self.coder {
					Coder::Encode(enc) => {
						let bounds = bounds(itheta);
						enc.encode(bounds.start as u32..bounds.end as u32, ft as u32);
					}
					Coder::Decode(dec) => {
						let symbol = dec.decode(ft as u32);
						let fs = symbol.index() as i32;
						itheta = if fs < (x0 + 1) * p0 {
							fs / p0
						} else {
							x0 + 1 + (fs - (x0 + 1) * p0)
						};
						let bounds = bounds(itheta);
						symbol.update(bounds.start as u32..bounds.end as u32);
					}
				}
			} else if b0 > 1 || stereo {
				itheta = self.coder.uint(itheta as u32, (qn + 1) as u32) as i32;
			} else {
				let ft = ((qn >> 1) + 1) * ((qn >> 1) + 1);
				match &mut self.coder {
					Coder::Encode(enc) => {
						let (fl, fs) = if itheta <= qn >> 1 {
							((itheta * (itheta + 1)) >> 1, itheta + 1)
						} else {
							(ft - (((qn + 1 - itheta) * (qn + 2 - itheta)) >> 1), qn + 1 - itheta)
						};
						enc.encode(fl as u32..(fl + fs) as u32, ft as u32);
					}
					Coder::Decode(dec) => {
						let symbol = dec.decode(ft as u32);
						let fm = symbol.index() as i32;
						let (fl, fs);
						if fm < (((qn >> 1) * ((qn >> 1) + 1)) >> 1) {
							itheta = (math::isqrt32(8 * fm as u32 + 1) as i32 - 1) >> 1;
							fs = itheta + 1;
							fl = (itheta * (itheta + 1)) >> 1;
						} else {
							itheta = (2 * (qn + 1) - math::isqrt32(8 * (ft - fm - 1) as u32 + 1) as i32) >> 1;
							fs = qn + 1 - itheta;
							fl = ft - (((qn + 1 - itheta) * (qn + 2 - itheta)) >> 1);
						}
						symbol.update(fl as u32..(fl + fs) as u32);
					}
				}
			}
			itheta = (itheta as u32 * 16384 / qn as u32) as i32;
			if encoding && stereo {
				let band_e = self.band_e.expect("encoding has band energies");
				if itheta == 0 {
					intensity_stereo(x, y, band_e, self.band);
				} else {
					stereo_split(x, y);
				}
			}
		} else if stereo {
			if encoding {
				inv = itheta > 8192 && !self.disable_inv;
				if inv {
					for y in y.iter_mut() {
						*y = -*y;
					}
				}
				let band_e = self.band_e.expect("encoding has band energies");
				intensity_stereo(x, y, band_e, self.band);
			}
			inv = if *b > 2 << BITRES && self.remaining_bits > 2 << BITRES {
				self.coder.bit_logp(inv, 2)
			} else {
				false
			};
			// Phase inversion is overridden to keep downmixing safe.
			if self.disable_inv {
				inv = false;
			}
			itheta = 0;
		}
		let qalloc = self.coder.tell_frac() as i32 - tell;
		*b -= qalloc;

		let (imid, iside, delta);
		if itheta == 0 {
			imid = 32767;
			iside = 0;
			*fill &= (1 << blocks) - 1;
			delta = -16384;
		} else if itheta == 16384 {
			imid = 0;
			iside = 32767;
			*fill &= ((1 << blocks) - 1) << blocks;
			delta = 16384;
		} else {
			imid = i32::from(math::bitexact_cos(itheta as i16));
			iside = i32::from(math::bitexact_cos((16384 - itheta) as i16));
			// The mid and side allocation that minimizes squared error in this band.
			delta = frac_mul16((n_i - 1) << 7, math::bitexact_log2tan(iside, imid));
		}
		Split {
			inv,
			imid,
			iside,
			delta,
			itheta,
			qalloc,
		}
	}

	/// Quantize the encoder's angle `itheta` (a quarter turn at 16384) to one of `qn + 1`
	/// steps, rounding as `theta_round` asks.
	fn quantize_theta(&self, itheta: i32, qn: i32, n: i32, b: i32, stereo: bool) -> i32 {
		if stereo && self.theta_round != 0 {
			// Bias towards itheta 0 and 16384.
			let bias = if itheta > 8192 { 32767 / qn } else { -32767 / qn };
			let down = (qn - 1).min(0.max((itheta * qn + bias) >> 14));
			return if self.theta_round < 0 { down } else { down + 1 };
		}
		let mut itheta = (itheta * qn + 8192) >> 14;
		if !stereo && self.avoid_split_noise && itheta > 0 && itheta < qn {
			// If the allocation would inject noise into one half, give that half no energy.
			let unquantized = (itheta as u32 * 16384 / qn as u32) as i32;
			let imid = i32::from(math::bitexact_cos(unquantized as i16));
			let iside = i32::from(math::bitexact_cos((16384 - unquantized) as i16));
			let delta = frac_mul16((n - 1) << 7, math::bitexact_log2tan(iside, imid));
			if delta > b {
				itheta = qn;
			} else if delta < -b {
				itheta = 0;
			}
		}
		itheta
	}

	/// Code one-bin bands, which code only a sign per channel.
	fn quant_band_n1(&mut self, x: &mut [f32], y: Option<&mut [f32]>, lowband_out: Option<&mut [f32]>) -> u32 {
		let mut code_sign = |sample: &mut f32| {
			let mut sign = 0;
			if self.remaining_bits >= 1 << BITRES {
				sign = self.coder.bits(u32::from(*sample < 0.0), 1);
				self.remaining_bits -= 1 << BITRES;
			}
			if self.resynth {
				*sample = if sign != 0 { -1.0 } else { 1.0 };
			}
		};
		code_sign(&mut x[0]);
		if let Some(y) = y {
			code_sign(&mut y[0]);
		}
		if let Some(out) = lowband_out {
			out[0] = x[0];
		}
		1
	}

	/// Code a mono partition, splitting it in two and recursing while its bits exceed what
	/// one codebook codes.
	#[expect(
		clippy::too_many_arguments,
		reason = "mirrors libopus's quant_partition, which recurses on each half"
	)]
	fn quant_partition(
		&mut self,
		x: &mut [f32],
		mut b: i32,
		mut blocks: usize,
		lowband: Option<&mut [f32]>,
		mut lm: i32,
		gain: f32,
		mut fill: u32,
	) -> u32 {
		let mut n = x.len();
		let b0 = blocks;
		let i = self.band;
		// Split when we need 1.5 more bits than the codebook can produce.
		let split = lm != -1 && n > 2 && {
			let cache = rate::pulse_cache(i, lm);
			b > i32::from(cache[usize::from(cache[0])]) + 12
		};
		if split {
			n >>= 1;
			let (x, y) = x.split_at_mut(n);
			lm -= 1;
			if blocks == 1 {
				fill = (fill & 1) | (fill << 1);
			}
			blocks = (blocks + 1) >> 1;
			let split = self.compute_theta(x, y, &mut b, blocks, b0, lm, false, &mut fill);
			let mid = (1.0 / 32768.0) * split.imid as f32;
			let side = (1.0 / 32768.0) * split.iside as f32;
			let itheta = split.itheta;
			let mut delta = split.delta;

			// Give low-energy MDCTs more bits than they would otherwise deserve.
			if b0 > 1 && itheta & 0x3fff != 0 {
				if itheta > 8192 {
					// A rough approximation of pre-echo masking.
					delta -= delta >> (4 - lm);
				} else {
					// A forward-masking slope of 1.5 dB per 10 ms.
					delta = 0.min(delta + ((n as i32) << BITRES >> (5 - lm)));
				}
			}
			let mut mbits = 0.max(b.min((b - delta) / 2));
			let mut sbits = b - mbits;
			self.remaining_bits -= split.qalloc;

			let (lowband, next_lowband2) = match lowband {
				Some(lowband) => {
					let (low, high) = lowband.split_at_mut(n);
					(Some(low), Some(high))
				}
				None => (None, None),
			};

			let mut rebalance = self.remaining_bits;

			let cm = if mbits >= sbits {
				let mut c = self.quant_partition(x, mbits, blocks, lowband, lm, gain * mid, fill);
				rebalance = mbits - (rebalance - self.remaining_bits);
				if rebalance > 3 << BITRES && itheta != 0 {
					sbits += rebalance - (3 << BITRES);
				}
				c |=
					self.quant_partition(y, sbits, blocks, next_lowband2, lm, gain * side, fill >> blocks) << (b0 >> 1);
				c
			} else {
				let mut c =
					self.quant_partition(y, sbits, blocks, next_lowband2, lm, gain * side, fill >> blocks) << (b0 >> 1);
				rebalance = sbits - (rebalance - self.remaining_bits);
				if rebalance > 3 << BITRES && itheta != 16384 {
					mbits += rebalance - (3 << BITRES);
				}
				c |= self.quant_partition(x, mbits, blocks, lowband, lm, gain * mid, fill);
				c
			};
			return cm;
		}

		// The basic case, without a split.
		let mut q = rate::bits2pulses(i, lm, b);
		let mut curr_bits = rate::pulses2bits(i, lm, q);
		self.remaining_bits -= curr_bits;
		// Never bust the budget.
		while self.remaining_bits < 0 && q > 0 {
			self.remaining_bits += curr_bits;
			q -= 1;
			curr_bits = rate::pulses2bits(i, lm, q);
			self.remaining_bits -= curr_bits;
		}
		if q != 0 {
			let k = rate::get_pulses(q) as usize;
			return match &mut self.coder {
				Coder::Encode(enc) => vq::alg_quant(x, k, self.spread, blocks, enc, gain, self.resynth),
				Coder::Decode(dec) => vq::alg_unquant(x, k, self.spread, blocks, dec, gain),
			};
		}

		// No pulses: fill the band anyway, which only reconstruction needs.
		if !self.resynth {
			return 0;
		}
		let cm_mask = ((1u64 << blocks) - 1) as u32;
		fill &= cm_mask;
		if fill == 0 {
			x.fill(0.0);
			return 0;
		}
		let cm = match lowband {
			None => {
				// Noise.
				for x in x.iter_mut() {
					self.seed = math::lcg_rand(self.seed);
					*x = math::lcg_sample(self.seed);
				}
				cm_mask
			}
			Some(lowband) => {
				// The folded spectrum, about 48 dB below the normal folding level.
				for (x, &low) in x.iter_mut().zip(lowband.iter()) {
					self.seed = math::lcg_rand(self.seed);
					let tmp = if self.seed & 0x8000 != 0 {
						1.0 / 256.0
					} else {
						-1.0 / 256.0
					};
					*x = low + tmp;
				}
				fill
			}
		};
		vq::renormalise(x, gain);
		cm
	}

	/// Code a mono band, changing its time-frequency resolution around the partition.
	#[expect(
		clippy::too_many_arguments,
		reason = "mirrors libopus's quant_band, shared by mono, mid, and side"
	)]
	fn quant_band(
		&mut self,
		x: &mut [f32],
		b: i32,
		mut blocks: usize,
		mut lowband: Option<&mut [f32]>,
		lm: i32,
		lowband_out: Option<&mut [f32]>,
		gain: f32,
		mut fill: u32,
	) -> u32 {
		const BIT_INTERLEAVE: [u8; 16] = [0, 1, 1, 1, 2, 3, 3, 3, 2, 3, 3, 3, 2, 3, 3, 3];
		const BIT_DEINTERLEAVE: [u8; 16] = [
			0x00, 0x03, 0x0C, 0x0F, 0x30, 0x33, 0x3C, 0x3F, 0xC0, 0xC3, 0xCC, 0xCF, 0xF0, 0xF3, 0xFC, 0xFF,
		];
		let n = x.len();
		let n0 = n;
		let b0 = blocks;
		let long_blocks = b0 == 1;
		let encoding = self.coder.encoding();
		let mut tf_change = self.tf_change;
		let mut n_b = n / blocks;

		if n == 1 {
			return self.quant_band_n1(x, None, lowband_out);
		}

		let recombine = tf_change.max(0) as usize;
		// Band recombining to increase frequency resolution.
		for k in 0..recombine {
			if encoding {
				haar1(x, n >> k, 1 << k);
			}
			if let Some(lowband) = lowband.as_deref_mut() {
				haar1(lowband, n >> k, 1 << k);
			}
			fill =
				u32::from(BIT_INTERLEAVE[(fill & 0xF) as usize]) | u32::from(BIT_INTERLEAVE[(fill >> 4) as usize]) << 2;
		}
		blocks >>= recombine;
		n_b <<= recombine;

		// Increasing the time resolution.
		let mut time_divide = 0;
		while n_b & 1 == 0 && tf_change < 0 {
			if encoding {
				haar1(x, n_b, blocks);
			}
			if let Some(lowband) = lowband.as_deref_mut() {
				haar1(lowband, n_b, blocks);
			}
			fill |= fill << blocks;
			blocks <<= 1;
			n_b >>= 1;
			time_divide += 1;
			tf_change += 1;
		}
		let b0 = blocks;
		let n_b0 = n_b;

		// Reorganize the samples in time order instead of frequency order.
		if b0 > 1 {
			if encoding {
				deinterleave_hadamard(x, n_b >> recombine, b0 << recombine, long_blocks);
			}
			if let Some(lowband) = lowband.as_deref_mut() {
				deinterleave_hadamard(lowband, n_b >> recombine, b0 << recombine, long_blocks);
			}
		}

		let mut cm = self.quant_partition(x, b, blocks, lowband, lm, gain, fill);
		if !self.resynth {
			return cm;
		}

		// Undo the reorganization, back to frequency order.
		if b0 > 1 {
			interleave_hadamard(x, n_b >> recombine, b0 << recombine, long_blocks);
		}
		// Undo the time-frequency changes.
		n_b = n_b0;
		blocks = b0;
		for _ in 0..time_divide {
			blocks >>= 1;
			n_b <<= 1;
			cm |= cm >> blocks;
			haar1(x, n_b, blocks);
		}
		for k in 0..recombine {
			cm = u32::from(BIT_DEINTERLEAVE[cm as usize]);
			haar1(x, n0 >> k, 1 << k);
		}
		blocks <<= recombine;

		// Scale the output for later folding.
		if let Some(out) = lowband_out {
			let scale = math::sqrt(n0 as f32);
			for (out, &x) in out.iter_mut().zip(x.iter()) {
				*out = scale * x;
			}
		}
		cm & ((1 << blocks) - 1)
	}

	/// Code a stereo band as mid and side.
	#[expect(clippy::too_many_arguments, reason = "mirrors libopus's quant_band_stereo")]
	fn quant_band_stereo(
		&mut self,
		x: &mut [f32],
		y: &mut [f32],
		mut b: i32,
		blocks: usize,
		lowband: Option<&mut [f32]>,
		lm: i32,
		lowband_out: Option<&mut [f32]>,
		mut fill: u32,
	) -> u32 {
		let n = x.len();
		if n == 1 {
			return self.quant_band_n1(x, Some(y), lowband_out);
		}
		let orig_fill = fill;
		if let Some(band_e) = self.band_e {
			let (left, right) = (band_e[self.band], band_e[BANDS + self.band]);
			if left < MIN_STEREO_ENERGY || right < MIN_STEREO_ENERGY {
				if left > right {
					y.copy_from_slice(x);
				} else {
					x.copy_from_slice(y);
				}
			}
		}
		let split = self.compute_theta(x, y, &mut b, blocks, blocks, lm, true, &mut fill);
		let mid = (1.0 / 32768.0) * split.imid as f32;
		let side = (1.0 / 32768.0) * split.iside as f32;
		let itheta = split.itheta;
		let cm;

		if n == 2 {
			// Mid and side are orthogonal, so the side codes as one sign bit.
			let mut mbits = b;
			let mut sbits = 0;
			if itheta != 0 && itheta != 16384 {
				sbits = 1 << BITRES;
			}
			mbits -= sbits;
			let swap = itheta > 8192;
			self.remaining_bits -= split.qalloc + sbits;
			let (x2, y2) = if swap { (&mut *y, &mut *x) } else { (&mut *x, &mut *y) };
			let mut sign = 0;
			if sbits != 0 {
				sign = self.coder.bits(u32::from(x2[0] * y2[1] - x2[1] * y2[0] < 0.0), 1) as i32;
			}
			let sign = 1 - 2 * sign;
			// orig_fill folds the side even when itheta 16384 cleared fill's low bits.
			cm = self.quant_band(x2, mbits, blocks, lowband, lm, lowband_out, 1.0, orig_fill);
			// N = 2 never splits, so cm is 1 or 0 (a collapsed fold) and needs no mixing.
			y2[0] = (-sign) as f32 * x2[1];
			y2[1] = sign as f32 * x2[0];
			if self.resynth {
				x[0] *= mid;
				x[1] *= mid;
				y[0] *= side;
				y[1] *= side;
				let tmp = x[0];
				x[0] = tmp - y[0];
				y[0] += tmp;
				let tmp = x[1];
				x[1] = tmp - y[1];
				y[1] += tmp;
			}
		} else {
			let mut mbits = 0.max(b.min((b - split.delta) / 2));
			let mut sbits = b - mbits;
			self.remaining_bits -= split.qalloc;
			let mut rebalance = self.remaining_bits;
			// The mid stays unscaled, as folding needs it normalized. A stereo split's high fill
			// bits are always zero, so the side never folds.
			if mbits >= sbits {
				let mut c = self.quant_band(x, mbits, blocks, lowband, lm, lowband_out, 1.0, fill);
				rebalance = mbits - (rebalance - self.remaining_bits);
				if rebalance > 3 << BITRES && itheta != 0 {
					sbits += rebalance - (3 << BITRES);
				}
				c |= self.quant_band(y, sbits, blocks, None, lm, None, side, fill >> blocks);
				cm = c;
			} else {
				let mut c = self.quant_band(y, sbits, blocks, None, lm, None, side, fill >> blocks);
				rebalance = sbits - (rebalance - self.remaining_bits);
				if rebalance > 3 << BITRES && itheta != 16384 {
					mbits += rebalance - (3 << BITRES);
				}
				c |= self.quant_band(x, mbits, blocks, lowband, lm, lowband_out, 1.0, fill);
				cm = c;
			}
			if self.resynth {
				stereo_merge(x, y, mid);
			}
		}
		if self.resynth && split.inv {
			for y in y.iter_mut() {
				*y = -*y;
			}
		}
		cm
	}
}

/// Rotate mid and side back to left and right, renormalizing both.
fn stereo_merge(x: &mut [f32], y: &mut [f32], mid: f32) {
	// The norms of X+Y and X-Y, as |X|^2 + |Y|^2 +/- 2 sum(xy).
	let xp = inner_prod(y, x);
	let side = inner_prod(y, y);
	// Compensate for the mid normalization.
	let xp = mid * xp;
	let el = mid * mid + side - 2.0 * xp;
	let er = mid * mid + side + 2.0 * xp;
	if er < 6e-4 || el < 6e-4 {
		y.copy_from_slice(x);
		return;
	}
	let lgain = math::rsqrt(el);
	let rgain = math::rsqrt(er);
	for (x, y) in x.iter_mut().zip(y.iter_mut()) {
		// Apply the mid scaling; the side is already scaled.
		let l = mid * *x;
		let r = *y;
		*x = lgain * (l - r);
		*y = rgain * (l + r);
	}
}

/// One level of the Haar transform over `n0` bins interleaved by `stride`.
pub(super) fn haar1(x: &mut [f32], n0: usize, stride: usize) {
	for i in 0..stride {
		for j in 0..n0 >> 1 {
			let a = stride * 2 * j + i;
			let b = stride * (2 * j + 1) + i;
			let tmp1 = FRAC_1_SQRT_2 * x[a];
			let tmp2 = FRAC_1_SQRT_2 * x[b];
			x[a] = tmp1 + tmp2;
			x[b] = tmp1 - tmp2;
		}
	}
}

/// The ordery permutation of each Hadamard size from 2 to 16, starting at `stride - 2`: a
/// bit-reversed Gray code, inverted to put DC last.
const ORDERY: [usize; 30] = [
	1, 0, 3, 0, 2, 1, 7, 0, 4, 3, 6, 1, 5, 2, 15, 0, 8, 7, 12, 3, 11, 4, 14, 1, 9, 6, 13, 2, 10, 5,
];

/// Group the `stride` interleaved blocks of `x` into contiguous runs.
fn deinterleave_hadamard(x: &mut [f32], n0: usize, stride: usize, hadamard: bool) {
	let n = n0 * stride;
	let mut tmp = [0.0f32; MAX_BAND];
	for i in 0..stride {
		let row = if hadamard { ORDERY[stride - 2 + i] } else { i };
		for j in 0..n0 {
			tmp[row * n0 + j] = x[j * stride + i];
		}
	}
	x[..n].copy_from_slice(&tmp[..n]);
}

/// Interleave the contiguous runs of `x` back into `stride` blocks.
fn interleave_hadamard(x: &mut [f32], n0: usize, stride: usize, hadamard: bool) {
	let n = n0 * stride;
	let mut tmp = [0.0f32; MAX_BAND];
	for i in 0..stride {
		let row = if hadamard { ORDERY[stride - 2 + i] } else { i };
		for j in 0..n0 {
			tmp[j * stride + i] = x[row * n0 + j];
		}
	}
	x[..n].copy_from_slice(&tmp[..n]);
}

fn frac_mul16(a: i32, b: i32) -> i32 {
	(16384 + i32::from(a as i16) * i32::from(b as i16)) >> 15
}

/// How the frame's spectrum is coded, beyond its bit allocation.
pub(super) struct Coding<'a> {
	pub start: usize,
	pub end: usize,
	pub short_blocks: bool,
	pub spread: usize,
	pub tf_res: &'a [i32; BANDS],
	/// The frame's eighth bits, less the anti-collapse reservation.
	pub total_bits: i32,
	pub lm: usize,
	pub disable_inv: bool,
}

/// Which way the spectrum is coded.
pub(super) enum Direction<'c, 'a> {
	Decode(&'c mut range::Decoder<'a>),
	/// Encode the spectrum of bands with amplitudes `band_e`; from complexity 8, stereo
	/// bands try rounding their angle both ways and keep the less distorted.
	Encode {
		enc: &'c mut range::Encoder<'a>,
		band_e: &'c [f32; 2 * BANDS],
		complexity: usize,
	},
}

/// Code every band's normalized spectrum, decoding into `spectrum` or encoding from it,
/// returning each band and channel's collapse mask.
pub(super) fn quant_all_bands(
	coding: &Coding,
	alloc: &Allocation,
	spectrum: Channels,
	direction: Direction,
	seed: &mut u32,
) -> [u8; 2 * BANDS] {
	let Coding {
		start,
		end,
		short_blocks,
		spread,
		tf_res,
		total_bits,
		lm,
		disable_inv,
	} = *coding;
	let Channels { x: x_all, y: mut y_all } = spectrum;
	let channels = if y_all.is_some() { 2 } else { 1 };
	let m = 1 << lm;
	let blocks = if short_blocks { m } else { 1 };
	let mut dual_stereo = alloc.dual_stereo;
	let (coder, band_e, theta_rdo) = match direction {
		Direction::Decode(dec) => (Coder::Decode(dec), None, false),
		Direction::Encode {
			enc,
			band_e,
			complexity,
		} => (
			Coder::Encode(enc),
			Some(band_e),
			channels == 2 && !dual_stereo && complexity >= 8,
		),
	};
	let resynth = band_e.is_none() || theta_rdo;
	let norm_offset = band_start(start, m);
	// Folding memory for each channel; the last band needs none.
	let norm2_offset = band_start(BANDS - 1, m) - norm_offset;
	let mut norm = [0.0f32; 2 * MAX_NORM];
	let mut collapse_masks = [0u8; 2 * BANDS];
	// Scratch every band overwrites before reading, made once a frame rather than per band.
	let mut lowband_buf = [0.0f32; MAX_BAND];
	let mut rdo = theta_rdo.then(Rdo::new);
	let mut lowband_offset = 0;
	let mut update_lowband = true;
	let mut balance = alloc.balance;
	let coded_bands = alloc.coded_bands;
	let mut ctx = Ctx {
		coder,
		band_e,
		resynth,
		band: start,
		intensity: alloc.intensity,
		spread,
		tf_change: 0,
		remaining_bits: 0,
		seed: *seed,
		disable_inv,
		theta_round: 0,
		// Avoid injecting noise in the first band of transients.
		avoid_split_noise: blocks > 1,
	};

	for i in start..end {
		ctx.band = i;
		let last = i == end - 1;
		let bins = band_start(i, m)..band_start(i + 1, m);
		let n = bins.len();
		let tell = ctx.coder.tell_frac() as i32;

		// How many bits to give this band.
		if i != start {
			balance -= tell;
		}
		let remaining_bits = total_bits - tell - 1;
		ctx.remaining_bits = remaining_bits;
		let b = if i < coded_bands {
			let curr_balance = balance / 3.min(coded_bands - i) as i32;
			0.max(16383.min((remaining_bits + 1).min(alloc.pulses[i] + curr_balance)))
		} else {
			0
		};

		if resynth
			&& (band_start(i, m) >= n + band_start(start, m) || i == start + 1)
			&& (update_lowband || lowband_offset == 0)
		{
			lowband_offset = i;
		}
		if i == start + 1 {
			special_hybrid_folding(&mut norm, norm2_offset, start, m, dual_stereo);
		}

		ctx.tf_change = tf_res[i];

		// A conservative estimate of the collapse masks of the bands folded from.
		let mut effective_lowband = None;
		let (mut x_cm, mut y_cm);
		if lowband_offset != 0 && (spread != SPREAD_AGGRESSIVE || blocks > 1 || ctx.tf_change < 0) {
			// Never repeat spectral content within one band.
			let effective = band_start(lowband_offset, m).saturating_sub(norm_offset + n);
			effective_lowband = Some(effective);
			let mut fold_start = lowband_offset;
			loop {
				fold_start -= 1;
				if band_start(fold_start, m) <= effective + norm_offset {
					break;
				}
			}
			let mut fold_end = lowband_offset - 1;
			loop {
				fold_end += 1;
				if fold_end >= i || band_start(fold_end, m) >= effective + norm_offset + n {
					break;
				}
			}
			x_cm = 0;
			y_cm = 0;
			let mut fold_i = fold_start;
			loop {
				x_cm |= u32::from(collapse_masks[fold_i * channels]);
				y_cm |= u32::from(collapse_masks[fold_i * channels + channels - 1]);
				fold_i += 1;
				if fold_i >= fold_end {
					break;
				}
			}
		} else {
			// Folding from the generator, all blocks are (almost always) nonzero.
			x_cm = (1 << blocks) - 1;
			y_cm = x_cm;
		}

		if dual_stereo && i == alloc.intensity {
			// Switch off dual stereo to do intensity.
			dual_stereo = false;
			if resynth {
				let len = band_start(i, m) - norm_offset;
				for j in 0..len {
					norm[j] = 0.5 * (norm[j] + norm[norm2_offset + j]);
				}
			}
		}

		let out = band_start(i, m) - norm_offset;
		let x = &mut x_all[bins.clone()];
		if dual_stereo {
			let y = &mut y_all.as_deref_mut().expect("dual stereo has two channels")[bins.clone()];
			let low = fold_source(&mut lowband_buf, &norm, effective_lowband, n);
			let lowband_out = (!last).then(|| &mut norm[out..out + n]);
			x_cm = ctx.quant_band(x, b / 2, blocks, low, lm as i32, lowband_out, 1.0, x_cm);
			let low = fold_source(&mut lowband_buf, &norm[norm2_offset..], effective_lowband, n);
			let lowband_out = (!last).then(|| &mut norm[norm2_offset + out..norm2_offset + out + n]);
			y_cm = ctx.quant_band(y, b / 2, blocks, low, lm as i32, lowband_out, 1.0, y_cm);
		} else {
			match y_all.as_deref_mut() {
				Some(y_all) => {
					let y = &mut y_all[bins.clone()];
					let fill = x_cm | y_cm;
					let stereo = move |ctx: &mut Ctx,
					                   norm: &mut [f32; 2 * MAX_NORM],
					                   lowband_buf: &mut [f32; MAX_BAND],
					                   x: &mut [f32],
					                   y: &mut [f32]| {
						let low = fold_source(lowband_buf, &norm[..], effective_lowband, n);
						let lowband_out = (!last).then(|| &mut norm[out..out + n]);
						ctx.quant_band_stereo(x, y, b, blocks, low, lm as i32, lowband_out, fill)
					};
					x_cm = if let Some(rdo) = rdo.as_mut().filter(|_| i < alloc.intensity) {
						// Code the band with its angle rounded down, then up, keeping the
						// less distorted.
						let band_e = band_e.expect("encoding has band energies");
						let w = channel_weights(band_e[i], band_e[i + BANDS]);
						let Rdo {
							x_save,
							y_save,
							x_down,
							y_down,
							norm_down,
							enc_down,
						} = rdo;
						x_save[..n].copy_from_slice(x);
						y_save[..n].copy_from_slice(y);
						let (x_save, y_save) = (&x_save[..n], &y_save[..n]);
						let distortion =
							|x: &[f32], y: &[f32]| w[0] * inner_prod(x_save, x) + w[1] * inner_prod(y_save, y);
						let enc_save = ctx.coder.encoder().checkpoint();
						let save_bytes = ctx.coder.encoder().range_bytes();
						let ctx_save = (ctx.remaining_bits, ctx.seed);

						ctx.theta_round = -1;
						let cm_down = stereo(&mut ctx, &mut norm, &mut lowband_buf, x, y);
						let dist_down = distortion(x, y);
						let enc_down = Snapshot::take(ctx.coder.encoder(), save_bytes, enc_down);
						let ctx_down = (ctx.remaining_bits, ctx.seed);
						x_down[..n].copy_from_slice(x);
						y_down[..n].copy_from_slice(y);
						if !last {
							norm_down[..n].copy_from_slice(&norm[out..out + n]);
						}

						ctx.coder.encoder().restore(&enc_save);
						(ctx.remaining_bits, ctx.seed) = ctx_save;
						x.copy_from_slice(x_save);
						y.copy_from_slice(y_save);
						// The first pass overwrote the folding data the second band reads.
						if i == start + 1 {
							special_hybrid_folding(&mut norm, norm2_offset, start, m, dual_stereo);
						}
						ctx.theta_round = 1;
						let cm_up = stereo(&mut ctx, &mut norm, &mut lowband_buf, x, y);
						let dist_up = distortion(x, y);

						if dist_down >= dist_up {
							enc_down.restore(ctx.coder.encoder());
							(ctx.remaining_bits, ctx.seed) = ctx_down;
							x.copy_from_slice(&x_down[..n]);
							y.copy_from_slice(&y_down[..n]);
							if !last {
								norm[out..out + n].copy_from_slice(&norm_down[..n]);
							}
							cm_down
						} else {
							cm_up
						}
					} else {
						ctx.theta_round = 0;
						stereo(&mut ctx, &mut norm, &mut lowband_buf, x, y)
					};
				}
				None => {
					let low = fold_source(&mut lowband_buf, &norm, effective_lowband, n);
					let lowband_out = (!last).then(|| &mut norm[out..out + n]);
					x_cm = ctx.quant_band(x, b, blocks, low, lm as i32, lowband_out, 1.0, x_cm | y_cm);
				}
			}
			y_cm = x_cm;
		}
		collapse_masks[i * channels] = x_cm as u8;
		collapse_masks[i * channels + channels - 1] = y_cm as u8;
		balance += alloc.pulses[i] + tell;

		// Update the folding position only while there is 1 bit per sample of depth.
		update_lowband = b > (n as i32) << BITRES;
		// Only the first band needs to avoid noise on a split; after it, there is folding.
		ctx.avoid_split_noise = false;
	}
	*seed = ctx.seed;
	collapse_masks
}

/// The copies the encoder's theta RDO keeps of a stereo band while it codes the band twice.
struct Rdo {
	x_save: [f32; MAX_BAND],
	y_save: [f32; MAX_BAND],
	x_down: [f32; MAX_BAND],
	y_down: [f32; MAX_BAND],
	norm_down: [f32; MAX_BAND],
	enc_down: [u8; MAX_FRAME_BYTES],
}

impl Rdo {
	fn new() -> Self {
		Self {
			x_save: [0.0; MAX_BAND],
			y_save: [0.0; MAX_BAND],
			x_down: [0.0; MAX_BAND],
			y_down: [0.0; MAX_BAND],
			norm_down: [0.0; MAX_BAND],
			enc_down: [0; MAX_FRAME_BYTES],
		}
	}
}

/// A copy of the `n` folding bins at `effective` in `norm`, which the band may transform.
fn fold_source<'b>(
	buf: &'b mut [f32; MAX_BAND],
	norm: &[f32],
	effective: Option<usize>,
	n: usize,
) -> Option<&'b mut [f32]> {
	let effective = effective?;
	let buf = &mut buf[..n];
	buf.copy_from_slice(&norm[effective..effective + n]);
	Some(buf)
}

/// Duplicate enough of the first band's folding data to fold the second, which is wider in
/// hybrid frames. CELT-only frames copy nothing.
fn special_hybrid_folding(norm: &mut [f32], norm2_offset: usize, start: usize, m: usize, dual_stereo: bool) {
	let n1 = m * rate::band_width(start) as usize;
	let n2 = m * rate::band_width(start + 1) as usize;
	if n2 <= n1 {
		return;
	}
	norm.copy_within(2 * n1 - n2..n1, n1);
	if dual_stereo {
		norm.copy_within(norm2_offset + 2 * n1 - n2..norm2_offset + n1, norm2_offset + n1);
	}
}
