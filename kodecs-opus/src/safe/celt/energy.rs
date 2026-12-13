//! Coding band energies, from libopus's celt/quant_bands.c and celt/laplace.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2009 Xiph.Org Foundation, and 2007-2009 Jean-Marc
//! Valin.

use super::coder::Snapshot;
use super::math;
use super::{BANDS, MAX_FRAME_BYTES};
use crate::safe::range;

/// The most fine energy bits a band takes.
pub(super) const MAX_FINE_BITS: i32 = 8;

/// Mean energy in each band, quantized in Q4 and converted back to float.
pub(super) const E_MEANS: [f32; 25] = [
	6.437_5, 6.25, 5.75, 5.312_5, 5.062_5, 4.812_5, 4.5, 4.375, 4.875, 4.687_5, 4.562_5, 4.437_5, 4.875, 4.625,
	4.312_5, 4.5, 4.375, 4.625, 4.75, 4.437_5, 3.75, 3.75, 3.75, 3.75, 3.75,
];

/// Inter-frame prediction coefficients per frame size: 0.9, 0.8, 0.65, and 0.5.
const PRED_COEF: [f32; 4] = [
	29440.0 / 32768.0,
	26112.0 / 32768.0,
	21248.0 / 32768.0,
	16384.0 / 32768.0,
];
const BETA_COEF: [f32; 4] = [
	30147.0 / 32768.0,
	22282.0 / 32768.0,
	12124.0 / 32768.0,
	6554.0 / 32768.0,
];
const BETA_INTRA: f32 = 4915.0 / 32768.0;

/// Laplace model parameters for the coarse energy: per frame size, inter then intra, the
/// probability of zero and the decay rate of each band, both in Q8.
const E_PROB_MODEL: [[[u8; 42]; 2]; 4] = [
	[
		[
			72, 127, 65, 129, 66, 128, 65, 128, 64, 128, 62, 128, 64, 128, 64, 128, 92, 78, 92, 79, 92, 78, 90, 79,
			116, 41, 115, 40, 114, 40, 132, 26, 132, 26, 145, 17, 161, 12, 176, 10, 177, 11,
		],
		[
			24, 179, 48, 138, 54, 135, 54, 132, 53, 134, 56, 133, 55, 132, 55, 132, 61, 114, 70, 96, 74, 88, 75, 88,
			87, 74, 89, 66, 91, 67, 100, 59, 108, 50, 120, 40, 122, 37, 97, 43, 78, 50,
		],
	],
	[
		[
			83, 78, 84, 81, 88, 75, 86, 74, 87, 71, 90, 73, 93, 74, 93, 74, 109, 40, 114, 36, 117, 34, 117, 34, 143,
			17, 145, 18, 146, 19, 162, 12, 165, 10, 178, 7, 189, 6, 190, 8, 177, 9,
		],
		[
			23, 178, 54, 115, 63, 102, 66, 98, 69, 99, 74, 89, 71, 91, 73, 91, 78, 89, 86, 80, 92, 66, 93, 64, 102, 59,
			103, 60, 104, 60, 117, 52, 123, 44, 138, 35, 133, 31, 97, 38, 77, 45,
		],
	],
	[
		[
			61, 90, 93, 60, 105, 42, 107, 41, 110, 45, 116, 38, 113, 38, 112, 38, 124, 26, 132, 27, 136, 19, 140, 20,
			155, 14, 159, 16, 158, 18, 170, 13, 177, 10, 187, 8, 192, 6, 175, 9, 159, 10,
		],
		[
			21, 178, 59, 110, 71, 86, 75, 85, 84, 83, 91, 66, 88, 73, 87, 72, 92, 75, 98, 72, 105, 58, 107, 54, 115,
			52, 114, 55, 112, 56, 129, 51, 132, 40, 150, 33, 140, 29, 98, 35, 77, 42,
		],
	],
	[
		[
			42, 121, 96, 66, 108, 43, 111, 40, 117, 44, 123, 32, 120, 36, 119, 33, 127, 33, 134, 34, 139, 21, 147, 23,
			152, 20, 158, 25, 154, 26, 166, 21, 173, 16, 184, 13, 184, 10, 150, 13, 139, 15,
		],
		[
			22, 178, 63, 114, 74, 82, 84, 83, 92, 82, 103, 62, 96, 72, 96, 67, 101, 73, 107, 72, 113, 55, 118, 52, 125,
			52, 118, 52, 117, 55, 135, 49, 137, 39, 157, 32, 145, 29, 97, 33, 77, 40,
		],
	],
];

const SMALL_ENERGY_ICDF: [u8; 3] = [2, 1, 0];

/// The smallest probability of any Laplace symbol, and the symbols guaranteed it.
const LAPLACE_MINP: u32 = 1;
const LAPLACE_NMIN: u32 = 16;

/// The probability of +1 (and of -1) beyond the minimum, given the probability `fs0` of zero.
fn laplace_freq1(fs0: u32, decay: u32) -> u32 {
	let ft = 32768 - LAPLACE_MINP * (2 * LAPLACE_NMIN) - fs0;
	(ft * (16384 - decay)) >> 15
}

/// Encode `value` with the Laplace-like distribution `laplace_decode` reads, clamping it to
/// the largest magnitude the distribution codes.
fn laplace_encode(enc: &mut range::Encoder, value: &mut i32, mut fs: u32, decay: u32) {
	let mut fl = 0;
	let mut val = *value;
	if val != 0 {
		let s = -i32::from(val < 0);
		val = (val + s) ^ s;
		fl = fs;
		fs = laplace_freq1(fs, decay);
		// Search the decaying part of the distribution.
		let mut i = 1;
		while fs > 0 && i < val {
			fs *= 2;
			fl += fs + 2 * LAPLACE_MINP;
			fs = (fs * decay) >> 15;
			i += 1;
		}
		if fs == 0 {
			// Everything beyond has probability LAPLACE_MINP.
			let ndi_max = (32768 - fl + LAPLACE_MINP - 1) as i32;
			let ndi_max = (ndi_max - s) >> 1;
			let di = (val - i).min(ndi_max - 1);
			fl += ((2 * di + 1 + s) as u32) * LAPLACE_MINP;
			fs = LAPLACE_MINP.min(32768 - fl);
			*value = (i + di + s) ^ s;
		} else {
			fs += LAPLACE_MINP;
			fl += fs & !(s as u32);
		}
		debug_assert!(fl + fs <= 32768 && fs > 0);
	}
	enc.encode_bin(fl..fl + fs, 15);
}

/// Decode a value with a Laplace-like distribution: `fs` is the probability of zero and
/// `decay` the geometric decay, both in Q15.
fn laplace_decode(dec: &mut range::Decoder, mut fs: u32, decay: u32) -> i32 {
	let mut val = 0;
	let symbol = dec.decode_bin(15);
	let fm = symbol.index();
	let mut fl = 0;
	if fm >= fs {
		val += 1;
		fl = fs;
		fs = laplace_freq1(fs, decay) + LAPLACE_MINP;
		// Search the decaying part of the distribution.
		while fs > LAPLACE_MINP && fm >= fl + 2 * fs {
			fs *= 2;
			fl += fs;
			fs = ((fs - 2 * LAPLACE_MINP) * decay) >> 15;
			fs += LAPLACE_MINP;
			val += 1;
		}
		// Everything beyond has probability LAPLACE_MINP.
		if fs <= LAPLACE_MINP {
			let di = (fm - fl) >> 1;
			val += di as i32;
			fl += 2 * di * LAPLACE_MINP;
		}
		if fm < fl + fs {
			val = -val;
		} else {
			fl += fs;
		}
	}
	symbol.update(fl..(fl + fs).min(32768));
	val
}

/// Decode the coarse energy of bands `start..end` into `old`, predicted from the previous
/// frame unless `intra`.
pub(super) fn unquant_coarse(
	start: usize,
	end: usize,
	old: &mut [f32; 2 * BANDS],
	intra: bool,
	dec: &mut range::Decoder,
	channels: usize,
	lm: usize,
) {
	let prob_model = &E_PROB_MODEL[lm][usize::from(intra)];
	let (coef, beta) = if intra {
		(0.0, BETA_INTRA)
	} else {
		(PRED_COEF[lm], BETA_COEF[lm])
	};
	let mut prev = [0.0f32; 2];
	let budget = dec.len() as i32 * 8;
	for i in start..end {
		for (c, prev) in prev.iter_mut().enumerate().take(channels) {
			let tell = dec.tell() as i32;
			let qi = if budget - tell >= 15 {
				let pi = 2 * i.min(20);
				laplace_decode(dec, u32::from(prob_model[pi]) << 7, u32::from(prob_model[pi + 1]) << 6)
			} else if budget - tell >= 2 {
				let qi = dec.icdf(&SMALL_ENERGY_ICDF, 2) as i32;
				(qi >> 1) ^ -(qi & 1)
			} else if budget - tell >= 1 {
				-i32::from(dec.bit_logp(1))
			} else {
				-1
			};
			let q = qi as f32;
			let band = &mut old[i + c * BANDS];
			*band = math::max(-9.0, *band);
			*band = coef * *band + *prev + q;
			*prev = *prev + q - beta * q;
		}
	}
}

/// Decode the fine energy bits `fine_quant` allocates to each band.
pub(super) fn unquant_fine(
	start: usize,
	end: usize,
	old: &mut [f32; 2 * BANDS],
	fine_quant: &[i32; BANDS],
	dec: &mut range::Decoder,
	channels: usize,
) {
	for i in start..end {
		let extra = fine_quant[i];
		if extra <= 0 {
			continue;
		}
		if dec.tell() as i32 + channels as i32 * extra > dec.len() as i32 * 8 {
			continue;
		}
		for c in 0..channels {
			let q2 = dec.bits(extra as u32);
			// libopus then scales by a previous quantizer step only its encoder has; here it is one.
			let offset = (q2 as f32 + 0.5) * (1 << (14 - extra)) as f32 * (1.0 / 16384.0) - 0.5;
			old[i + c * BANDS] += offset;
		}
	}
}

/// Spend the bits left after the spectrum on one more fine energy bit per band, by priority.
#[expect(
	clippy::too_many_arguments,
	reason = "mirrors libopus's unquant_energy_finalise, which the decoder calls once"
)]
pub(super) fn unquant_finalise(
	start: usize,
	end: usize,
	old: &mut [f32; 2 * BANDS],
	fine_quant: &[i32; BANDS],
	fine_priority: &[i32; BANDS],
	mut bits_left: i32,
	dec: &mut range::Decoder,
	channels: usize,
) {
	for prio in 0..2 {
		let mut i = start;
		while i < end && bits_left >= channels as i32 {
			if fine_quant[i] >= MAX_FINE_BITS || fine_priority[i] != prio {
				i += 1;
				continue;
			}
			for c in 0..channels {
				let q2 = dec.bits(1);
				let offset = (q2 as f32 - 0.5) * (1 << (14 - fine_quant[i] - 1)) as f32 * (1.0 / 16384.0);
				old[i + c * BANDS] += offset;
				bits_left -= 1;
			}
			i += 1;
		}
	}
}

/// How the coarse energy of a frame is coded.
pub(super) struct Coarse<'a> {
	pub start: usize,
	pub end: usize,
	/// One past the last band with real energy.
	pub eff_end: usize,
	/// Each band's log2 amplitude, relative to its mean.
	pub band_log_e: &'a [f32; 2 * BANDS],
	/// The frame's size in bits.
	pub budget: i32,
	pub channels: usize,
	pub lm: usize,
	pub available_bytes: i32,
	pub force_intra: bool,
	/// Try intra coding too and keep whichever codes better.
	pub two_pass: bool,
	/// Expected packet loss, in percent.
	pub loss_rate: i32,
}

/// The squared change in each band's log2 energy since the last frame, capped at 200.
fn loss_distortion(e: &[f32; 2 * BANDS], old: &[f32; 2 * BANDS], start: usize, end: usize, channels: usize) -> f32 {
	let mut dist = 0.0f32;
	for c in 0..channels {
		for i in start..end {
			let d = e[i + c * BANDS] - old[i + c * BANDS];
			dist += d * d;
		}
	}
	math::min(200.0, dist)
}

/// Encode the coarse energy of bands `start..end`, updating `old` to the quantized energy and
/// `error` to what is left for fine quantization. `delayed_intra` tracks how much a lost
/// frame would hurt, which decides when intra coding pays off.
pub(super) fn quant_coarse(
	coarse: &Coarse,
	old: &mut [f32; 2 * BANDS],
	error: &mut [f32; 2 * BANDS],
	delayed_intra: &mut f32,
	enc: &mut range::Encoder,
) {
	let &Coarse {
		start,
		end,
		eff_end,
		band_log_e,
		budget,
		channels,
		lm,
		available_bytes,
		force_intra,
		loss_rate,
		..
	} = coarse;
	let c = channels as i32;
	let bands = (end - start) as i32;
	let mut two_pass = coarse.two_pass;
	let mut intra =
		force_intra || (!two_pass && *delayed_intra > (2 * c * bands) as f32 && available_bytes > bands * c);
	let intra_bias = (budget as f32 * *delayed_intra * loss_rate as f32 / (c * 512) as f32) as i32;
	let new_distortion = loss_distortion(band_log_e, old, start, eff_end, channels);

	if enc.tell() as i32 + 3 > budget {
		two_pass = false;
		intra = false;
	}

	let mut max_decay = 16.0f32;
	if end - start > 10 {
		max_decay = math::min(max_decay, 0.125 * available_bytes as f32);
	}
	let start_state = enc.checkpoint();
	let start_bytes = enc.range_bytes();
	let mut old_intra = *old;
	let mut error_intra = *error;
	let mut badness1 = 0;
	if two_pass || intra {
		badness1 = quant_coarse_pass(coarse, &mut old_intra, &mut error_intra, true, max_decay, enc);
	}

	if !intra {
		let tell_intra = enc.tell_frac() as i32;
		let mut intra_bytes = [0; MAX_FRAME_BYTES];
		let intra_state = Snapshot::take(enc, start_bytes, &mut intra_bytes);
		enc.restore(&start_state);
		let badness2 = quant_coarse_pass(coarse, old, error, false, max_decay, enc);
		if two_pass
			&& (badness1 < badness2 || (badness1 == badness2 && enc.tell_frac() as i32 + intra_bias > tell_intra))
		{
			intra_state.restore(enc);
			*old = old_intra;
			*error = error_intra;
			intra = true;
		}
	} else {
		*old = old_intra;
		*error = error_intra;
	}

	*delayed_intra = if intra {
		new_distortion
	} else {
		PRED_COEF[lm] * PRED_COEF[lm] * *delayed_intra + new_distortion
	};
}

/// One coarse energy encode, intra or predicted from `old`, returning how far the coded
/// values strayed from the wanted ones for lack of bits.
fn quant_coarse_pass(
	coarse: &Coarse,
	old: &mut [f32; 2 * BANDS],
	error: &mut [f32; 2 * BANDS],
	intra: bool,
	max_decay: f32,
	enc: &mut range::Encoder,
) -> i32 {
	let &Coarse {
		start,
		end,
		band_log_e,
		budget,
		channels,
		lm,
		..
	} = coarse;
	if enc.tell() as i32 + 3 <= budget {
		enc.bit_logp(intra, 3);
	}
	let prob_model = &E_PROB_MODEL[lm][usize::from(intra)];
	let (coef, beta) = if intra {
		(0.0, BETA_INTRA)
	} else {
		(PRED_COEF[lm], BETA_COEF[lm])
	};
	let mut badness = 0;
	let mut prev = [0.0f32; 2];
	for i in start..end {
		for (c, prev) in prev.iter_mut().enumerate().take(channels) {
			let band = i + c * BANDS;
			let x = band_log_e[band];
			let old_e = math::max(-9.0, old[band]);
			let f = x - coef * old_e - *prev;
			// Rounding to nearest is really important here.
			let mut qi = math::floor_int(0.5 + f);
			let decay_bound = math::max(-28.0, old[band]) - max_decay;
			// Keep the energy from falling too fast, as for single-bin bands.
			if qi < 0 && x < decay_bound {
				qi += (decay_bound - x) as i32;
				qi = qi.min(0);
			}
			let qi0 = qi;
			// Short of bits for every band's energy, assume something safe.
			let tell = enc.tell() as i32;
			let bits_left = budget - tell - 3 * channels as i32 * (end - i) as i32;
			if i != start && bits_left < 30 {
				if bits_left < 24 {
					qi = qi.min(1);
				}
				if bits_left < 16 {
					qi = qi.max(-1);
				}
			}
			if budget - tell >= 15 {
				let pi = 2 * i.min(20);
				laplace_encode(
					enc,
					&mut qi,
					u32::from(prob_model[pi]) << 7,
					u32::from(prob_model[pi + 1]) << 6,
				);
			} else if budget - tell >= 2 {
				qi = qi.clamp(-1, 1);
				enc.icdf(((2 * qi) ^ -i32::from(qi < 0)) as usize, &SMALL_ENERGY_ICDF, 2);
			} else if budget - tell >= 1 {
				qi = qi.min(0);
				enc.bit_logp(qi != 0, 1);
			} else {
				qi = -1;
			}
			error[band] = f - qi as f32;
			badness += (qi0 - qi).abs();
			let q = qi as f32;
			old[band] = coef * old_e + *prev + q;
			*prev = *prev + q - beta * q;
		}
	}
	badness
}

/// Encode the fine energy bits `fine_quant` allocates to each band.
pub(super) fn quant_fine(
	start: usize,
	end: usize,
	old: &mut [f32; 2 * BANDS],
	error: &mut [f32; 2 * BANDS],
	fine_quant: &[i32; BANDS],
	enc: &mut range::Encoder,
	channels: usize,
) {
	for (i, &bits) in fine_quant.iter().enumerate().take(end).skip(start) {
		if bits <= 0 {
			continue;
		}
		if enc.tell() as i32 + channels as i32 * bits > enc.len() as i32 * 8 {
			continue;
		}
		let levels = 1 << bits;
		for c in 0..channels {
			let band = i + c * BANDS;
			let q2 = math::floor_int((error[band] + 0.5) * levels as f32).clamp(0, levels - 1);
			enc.bits(q2 as u32, bits as u32);
			// libopus then scales by a previous quantizer step only its extended precision
			// layer has; here it is one.
			let offset = (q2 as f32 + 0.5) * (1 << (14 - bits)) as f32 * (1.0 / 16384.0) - 0.5;
			old[band] += offset;
			error[band] -= offset;
		}
	}
}

/// Spend the bits left after the spectrum on one more fine energy bit per band, by priority.
#[expect(
	clippy::too_many_arguments,
	reason = "mirrors libopus's quant_energy_finalise, which the encoder calls once"
)]
pub(super) fn quant_finalise(
	start: usize,
	end: usize,
	old: &mut [f32; 2 * BANDS],
	error: &mut [f32; 2 * BANDS],
	fine_quant: &[i32; BANDS],
	fine_priority: &[i32; BANDS],
	mut bits_left: i32,
	enc: &mut range::Encoder,
	channels: usize,
) {
	for prio in 0..2 {
		let mut i = start;
		while i < end && bits_left >= channels as i32 {
			if fine_quant[i] >= MAX_FINE_BITS || fine_priority[i] != prio {
				i += 1;
				continue;
			}
			for c in 0..channels {
				let band = i + c * BANDS;
				let q2 = u32::from(error[band] >= 0.0);
				enc.bits(q2, 1);
				let offset = (q2 as f32 - 0.5) * (1 << (14 - fine_quant[i] - 1)) as f32 * (1.0 / 16384.0);
				old[band] += offset;
				error[band] -= offset;
				bits_left -= 1;
			}
			i += 1;
		}
	}
}

/// Convert band amplitudes to log2, relative to each band's mean, with bands from `eff_end`
/// to `end` silent.
pub(super) fn amp2log2(
	eff_end: usize,
	end: usize,
	band_e: &[f32; 2 * BANDS],
	band_log_e: &mut [f32; 2 * BANDS],
	channels: usize,
) {
	for c in 0..channels {
		for i in 0..eff_end {
			band_log_e[i + c * BANDS] = math::log2(band_e[i + c * BANDS]) - E_MEANS[i];
		}
		band_log_e[c * BANDS + eff_end..c * BANDS + end].fill(-14.0);
	}
}
