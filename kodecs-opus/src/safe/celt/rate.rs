//! The bit allocation shared by encoder and decoder, from libopus's celt/rate.c and
//! celt/rate.h.
//! Copyright (c) 2007-2009 Xiph.Org Foundation.

use super::BANDS;
use super::energy::MAX_FINE_BITS;
use super::tables::{ALLOC_VECTORS, CACHE_BITS, CACHE_CAPS, CACHE_INDEX, EBANDS, LOG_N};
use crate::safe::range::{self, BIT_RESOLUTION};

const BITRES: i32 = BIT_RESOLUTION as i32;
const ALLOC_STEPS: i32 = 6;
const LOG_MAX_PSEUDO: usize = 6;
/// The fine energy offset from a band's fair share, in eighth bits per log2(N)/2.
const FINE_OFFSET: i32 = 21;
const ALLOC_VECTOR_COUNT: usize = ALLOC_VECTORS.len() / BANDS;

const LOG2_FRAC_TABLE: [u8; 24] = [
	0, 8, 13, 16, 19, 21, 23, 24, 26, 27, 28, 29, 30, 31, 32, 32, 33, 34, 34, 35, 36, 36, 37, 37,
];

/// The width of band `band` in MDCT bins at 2.5 ms.
pub(super) fn band_width(band: usize) -> i32 {
	i32::from(EBANDS[band + 1] - EBANDS[band])
}

/// The pulse cache of `band` split to `lm` (from -1), indexed by pseudo-pulse count, with
/// its length at 0.
pub(super) fn pulse_cache(band: usize, lm: i32) -> &'static [u8] {
	let index = CACHE_INDEX[(lm + 1) as usize * BANDS + band];
	&CACHE_BITS[index as usize..]
}

/// The pulse count a pseudo-pulse index codes.
pub(super) fn get_pulses(i: i32) -> i32 {
	if i < 8 { i } else { (8 + (i & 7)) << ((i >> 3) - 1) }
}

/// The pseudo-pulse count whose cost is nearest `bits` eighth bits.
pub(super) fn bits2pulses(band: usize, lm: i32, bits: i32) -> i32 {
	let cache = pulse_cache(band, lm);
	let mut lo = 0;
	let mut hi = i32::from(cache[0]);
	let bits = bits - 1;
	for _ in 0..LOG_MAX_PSEUDO {
		let mid = (lo + hi + 1) >> 1;
		if i32::from(cache[mid as usize]) >= bits {
			hi = mid;
		} else {
			lo = mid;
		}
	}
	let below = if lo == 0 { -1 } else { i32::from(cache[lo as usize]) };
	if bits - below <= i32::from(cache[hi as usize]) - bits {
		lo
	} else {
		hi
	}
}

/// The cost in eighth bits of `pulses` pseudo-pulses.
pub(super) fn pulses2bits(band: usize, lm: i32, pulses: i32) -> i32 {
	if pulses == 0 {
		0
	} else {
		i32::from(pulse_cache(band, lm)[pulses as usize]) + 1
	}
}

/// The most eighth bits each band can use.
pub(super) fn init_caps(lm: usize, channels: usize) -> [i32; BANDS] {
	std::array::from_fn(|i| {
		let n = band_width(i) << lm;
		let cap = i32::from(CACHE_CAPS[BANDS * (2 * lm + channels - 1) + i]);
		((cap + 64) * channels as i32 * n) >> 2
	})
}

/// The encoder's choices for the allocation's side information.
pub(super) struct Choices {
	/// The previous frame's coded bands, from which skipping takes hysteresis.
	pub prev_coded_bands: usize,
	/// The last band with signal worth coding.
	pub signal_bandwidth: usize,
	/// The first band to code with intensity stereo.
	pub intensity: usize,
	pub dual_stereo: bool,
}

/// Which way the allocation's skip, intensity, and dual stereo decisions go.
pub(super) enum Signal<'c, 'a> {
	Decode(&'c mut range::Decoder<'a>),
	Encode(&'c mut range::Encoder<'a>, Choices),
}

/// How a frame's bits divide between bands, as coded.
pub(super) struct Allocation {
	/// One past the last band coded with PVQ.
	pub coded_bands: usize,
	/// The first band coded with intensity stereo.
	pub intensity: usize,
	pub dual_stereo: bool,
	/// Bits over the caps, carried into the PVQ rebalancing.
	pub balance: i32,
	/// Eighth bits for each band's PVQ.
	pub pulses: [i32; BANDS],
	/// Fine energy bits per band.
	pub fine_quant: [i32; BANDS],
	/// Which bands take a leftover fine energy bit first.
	pub fine_priority: [i32; BANDS],
}

/// Interpolate the allocation tables to `total` eighth bits, coding the skip, intensity, and
/// dual stereo parameters.
#[expect(
	clippy::too_many_arguments,
	reason = "mirrors libopus's clt_compute_allocation, which encoder and decoder call once"
)]
pub(super) fn compute_allocation(
	start: usize,
	end: usize,
	offsets: &[i32; BANDS],
	cap: &[i32; BANDS],
	alloc_trim: i32,
	total: i32,
	channels: usize,
	lm: usize,
	signal: Signal,
) -> Allocation {
	let c = channels as i32;
	let lm_i = lm as i32;
	let mut total = total.max(0);
	let mut skip_start = start;
	// Reserve a bit to signal the end of manually skipped bands.
	let skip_rsv = if total >= 1 << BITRES { 1 << BITRES } else { 0 };
	total -= skip_rsv;
	// Reserve bits for the intensity and dual stereo parameters.
	let mut intensity_rsv = 0;
	let mut dual_stereo_rsv = 0;
	if channels == 2 {
		intensity_rsv = i32::from(LOG2_FRAC_TABLE[end - start]);
		if intensity_rsv > total {
			intensity_rsv = 0;
		} else {
			total -= intensity_rsv;
			dual_stereo_rsv = if total >= 1 << BITRES { 1 << BITRES } else { 0 };
			total -= dual_stereo_rsv;
		}
	}

	let mut thresh = [0; BANDS];
	let mut trim_offset = [0; BANDS];
	for j in start..end {
		let n = band_width(j);
		// Below this threshold, no PVQ bits are allocated.
		thresh[j] = (c << BITRES).max(((3 * n) << lm << BITRES) >> 4);
		// Tilt of the allocation curve.
		trim_offset[j] = (c * n * (alloc_trim - 5 - lm_i) * (end - j - 1) as i32 * (1 << (lm_i + BITRES))) >> 6;
		// Single-coefficient bands get less, as one coarse value per coefficient serves them.
		if n << lm == 1 {
			trim_offset[j] -= c << BITRES;
		}
	}

	let vector_bits = |row: usize, j: usize| (c * band_width(j) * i32::from(ALLOC_VECTORS[row * BANDS + j])) << lm >> 2;
	let mut lo = 1;
	let mut hi = ALLOC_VECTOR_COUNT as i32 - 1;
	loop {
		let mut done = false;
		let mut psum = 0;
		let mid = (lo + hi) >> 1;
		for j in (start..end).rev() {
			let mut bitsj = vector_bits(mid as usize, j);
			if bitsj > 0 {
				bitsj = (bitsj + trim_offset[j]).max(0);
			}
			bitsj += offsets[j];
			if bitsj >= thresh[j] || done {
				done = true;
				psum += bitsj.min(cap[j]);
			} else if bitsj >= c << BITRES {
				psum += c << BITRES;
			}
		}
		if psum > total {
			hi = mid - 1;
		} else {
			lo = mid + 1;
		}
		if lo > hi {
			break;
		}
	}
	let hi = lo as usize;
	let lo = hi - 1;
	let mut bits1 = [0; BANDS];
	let mut bits2 = [0; BANDS];
	for j in start..end {
		let mut bits1j = vector_bits(lo, j);
		let mut bits2j = if hi >= ALLOC_VECTOR_COUNT {
			cap[j]
		} else {
			vector_bits(hi, j)
		};
		if bits1j > 0 {
			bits1j = (bits1j + trim_offset[j]).max(0);
		}
		if bits2j > 0 {
			bits2j = (bits2j + trim_offset[j]).max(0);
		}
		if lo > 0 {
			bits1j += offsets[j];
		}
		bits2j += offsets[j];
		if offsets[j] > 0 {
			skip_start = j;
		}
		bits1[j] = bits1j;
		bits2[j] = (bits2j - bits1j).max(0);
	}

	Interp {
		start,
		end,
		skip_start,
		bits1: &bits1,
		bits2: &bits2,
		thresh: &thresh,
		cap,
		total,
		skip_rsv,
		intensity_rsv,
		dual_stereo_rsv,
		channels,
		lm,
	}
	.run(signal)
}

/// The inputs of libopus's `interp_bits2pulses`.
struct Interp<'a> {
	start: usize,
	end: usize,
	skip_start: usize,
	bits1: &'a [i32; BANDS],
	bits2: &'a [i32; BANDS],
	thresh: &'a [i32; BANDS],
	cap: &'a [i32; BANDS],
	total: i32,
	skip_rsv: i32,
	intensity_rsv: i32,
	dual_stereo_rsv: i32,
	channels: usize,
	lm: usize,
}

impl Interp<'_> {
	fn run(self, mut signal: Signal) -> Allocation {
		let Self {
			start,
			end,
			skip_start,
			bits1,
			bits2,
			thresh,
			cap,
			mut total,
			skip_rsv,
			mut intensity_rsv,
			mut dual_stereo_rsv,
			channels,
			lm,
		} = self;
		let c = channels as i32;
		let alloc_floor = c << BITRES;
		let stereo = i32::from(channels > 1);
		let log_m = (lm as i32) << BITRES;
		let ebands = |band: usize| i32::from(EBANDS[band]);

		let mut lo = 0;
		let mut hi = 1 << ALLOC_STEPS;
		for _ in 0..ALLOC_STEPS {
			let mid = (lo + hi) >> 1;
			let mut psum = 0;
			let mut done = false;
			for j in (start..end).rev() {
				let tmp = bits1[j] + ((mid * bits2[j]) >> ALLOC_STEPS);
				if tmp >= thresh[j] || done {
					done = true;
					// Never allocate more than a band can use.
					psum += tmp.min(cap[j]);
				} else if tmp >= alloc_floor {
					psum += alloc_floor;
				}
			}
			if psum > total {
				hi = mid;
			} else {
				lo = mid;
			}
		}
		let mut psum = 0;
		let mut done = false;
		let mut bits = [0; BANDS];
		for j in (start..end).rev() {
			let mut tmp = bits1[j] + ((lo * bits2[j]) >> ALLOC_STEPS);
			if tmp < thresh[j] && !done {
				tmp = if tmp >= alloc_floor { alloc_floor } else { 0 };
			} else {
				done = true;
			}
			tmp = tmp.min(cap[j]);
			bits[j] = tmp;
			psum += tmp;
		}

		// Decide which bands to skip, working backwards from the end.
		let mut coded_bands = end;
		loop {
			let j = coded_bands - 1;
			// Never skip the first band, nor one dynalloc boosted.
			if j <= skip_start {
				// Give back the bit reserved to end skipping.
				total += skip_rsv;
				break;
			}
			// The left-over bits this band would get, including those taken back from higher,
			// skipped bands.
			let mut left = total - psum;
			let width = ebands(coded_bands) - ebands(start);
			let percoeff = udiv(left, width);
			left -= width * percoeff;
			let rem = (left - (ebands(j) - ebands(start))).max(0);
			let band_width = ebands(coded_bands) - ebands(j);
			let mut band_bits = bits[j] + percoeff * band_width + rem;
			// Only a band above its threshold codes a skip decision; others are force-skipped,
			// which guarantees bits for the flag.
			if band_bits >= thresh[j].max(alloc_floor + (1 << BITRES)) {
				let keep = match &mut signal {
					Signal::Decode(dec) => dec.bit_logp(1),
					Signal::Encode(enc, choices) => {
						// The only choice here the bitstream doesn't dictate: hysteresis keeps
						// bands from flickering in and out, short of folding too deep.
						let depth_threshold = match coded_bands {
							18.. if j < choices.prev_coded_bands => 7,
							18.. => 9,
							_ => 0,
						};
						let keep = coded_bands <= start + 2
							|| (band_bits > (depth_threshold * band_width) << lm << BITRES >> 4
								&& j <= choices.signal_bandwidth);
						enc.bit_logp(keep, 1);
						keep
					}
				};
				if keep {
					break;
				}
				// A bit was spent to skip this band.
				psum += 1 << BITRES;
				band_bits -= 1 << BITRES;
			}
			// Reclaim the bits originally allocated to this band.
			psum -= bits[j] + intensity_rsv;
			if intensity_rsv > 0 {
				intensity_rsv = i32::from(LOG2_FRAC_TABLE[j - start]);
			}
			psum += intensity_rsv;
			if band_bits >= alloc_floor {
				// Enough for a fine energy bit per channel.
				psum += alloc_floor;
				bits[j] = alloc_floor;
			} else {
				bits[j] = 0;
			}
			coded_bands -= 1;
		}

		let intensity_total = (coded_bands + 1 - start) as u32;
		let intensity = match &mut signal {
			_ if intensity_rsv <= 0 => 0,
			Signal::Decode(dec) => start + dec.uint(intensity_total) as usize,
			Signal::Encode(enc, choices) => {
				let intensity = choices.intensity.min(coded_bands);
				enc.uint((intensity - start) as u32, intensity_total);
				intensity
			}
		};
		if intensity <= start {
			total += dual_stereo_rsv;
			dual_stereo_rsv = 0;
		}
		let dual_stereo = dual_stereo_rsv > 0
			&& match &mut signal {
				Signal::Decode(dec) => dec.bit_logp(1),
				Signal::Encode(enc, choices) => {
					enc.bit_logp(choices.dual_stereo, 1);
					choices.dual_stereo
				}
			};

		// Allocate the remaining bits.
		let mut left = total - psum;
		let width = ebands(coded_bands) - ebands(start);
		let percoeff = udiv(left, width);
		left -= width * percoeff;
		for (j, bits) in bits.iter_mut().enumerate().take(coded_bands).skip(start) {
			*bits += percoeff * (ebands(j + 1) - ebands(j));
		}
		for (j, bits) in bits.iter_mut().enumerate().take(coded_bands).skip(start) {
			let tmp = left.min(ebands(j + 1) - ebands(j));
			*bits += tmp;
			left -= tmp;
		}

		let mut fine_quant = [0; BANDS];
		let mut fine_priority = [0; BANDS];
		let mut balance = 0;
		for j in start..coded_bands {
			let n0 = band_width(j);
			let n = n0 << lm;
			let bit = bits[j] + balance;
			let mut excess;
			if n > 1 {
				excess = (bit - cap[j]).max(0);
				bits[j] = bit - excess;
				// Compensate for the extra degree of freedom in stereo.
				let den = c * n + i32::from(channels == 2 && n > 2 && !dual_stereo && j < intensity);
				let nc_log_n = den * (i32::from(LOG_N[j]) + log_m);
				// Offset the fine bits by log2(N)/2 + FINE_OFFSET from their fair share.
				let mut offset = (nc_log_n >> 1) - den * FINE_OFFSET;
				// N = 2 is the only point that doesn't match the curve.
				if n == 2 {
					offset += den << BITRES >> 2;
				}
				// Change the offset for the second and third fine energy bits.
				if bits[j] + offset < (den * 2) << BITRES {
					offset += nc_log_n >> 2;
				} else if bits[j] + offset < (den * 3) << BITRES {
					offset += nc_log_n >> 3;
				}
				// Divide with rounding.
				let rounded = (bits[j] + offset + (den << (BITRES - 1))).max(0);
				fine_quant[j] = udiv(rounded, den) >> BITRES;
				// Never bust the budget.
				if c * fine_quant[j] > bits[j] >> BITRES {
					fine_quant[j] = bits[j] >> stereo >> BITRES;
				}
				// More is useless; it is about as far as PVQ goes.
				fine_quant[j] = fine_quant[j].min(MAX_FINE_BITS);
				// A band rounded down or capped is a candidate for the final fine energy pass.
				fine_priority[j] = i32::from(fine_quant[j] * (den << BITRES) >= bits[j] + offset);
				// The rest go to PVQ.
				bits[j] -= (c * fine_quant[j]) << BITRES;
			} else {
				// A single bin spends everything but a sign bit on fine energy.
				excess = (bit - (c << BITRES)).max(0);
				bits[j] = bit - excess;
				fine_quant[j] = 0;
				fine_priority[j] = 1;
			}
			// Fine energy cannot use quant_all_bands' rebalancing, so rebalance it here.
			if excess > 0 {
				let extra_fine = (excess >> (stereo + BITRES)).min(MAX_FINE_BITS - fine_quant[j]);
				fine_quant[j] += extra_fine;
				let extra_bits = (extra_fine * c) << BITRES;
				fine_priority[j] = i32::from(extra_bits >= excess - balance);
				excess -= extra_bits;
			}
			balance = excess;
		}
		// Skipped bands spend all their bits on fine energy.
		for j in coded_bands..end {
			fine_quant[j] = bits[j] >> stereo >> BITRES;
			bits[j] = 0;
			fine_priority[j] = i32::from(fine_quant[j] < 1);
		}
		Allocation {
			coded_bands,
			intensity,
			dual_stereo,
			balance,
			pulses: bits,
			fine_quant,
			fine_priority,
		}
	}
}

/// libopus's `celt_udiv`: unsigned division of values it treats as unsigned.
fn udiv(n: i32, d: i32) -> i32 {
	(n as u32 / d as u32) as i32
}
