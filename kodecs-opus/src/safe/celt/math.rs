//! CELT's float and bit-exact integer helpers, from libopus's celt/mathops.h and celt/bands.c.
//! Copyright (c) 2002-2008 Jean-Marc Valin, 2007-2008 CSIRO, 2007-2009 Xiph.Org Foundation,
//! and 2024 Arm Limited.
//!
//! The float helpers keep C's comparison forms rather than `f32::max` and friends, which
//! treat NaN differently.

/// C's `MAX32` in a float build: the first argument when it compares greater.
pub(in crate::safe) fn max(a: f32, b: f32) -> f32 {
	if a > b { a } else { b }
}

/// C's `MIN32` in a float build: the first argument when it compares less.
pub(in crate::safe) fn min(a: f32, b: f32) -> f32 {
	if a < b { a } else { b }
}

/// `(float)sqrt(x)`, through double as C computes it.
pub(in crate::safe) fn sqrt(x: f32) -> f32 {
	f64::from(x).sqrt() as f32
}

/// `1.f/celt_sqrt(x)`.
pub(super) fn rsqrt(x: f32) -> f32 {
	1.0 / sqrt(x)
}

/// `cos(pi/2 * x)` through double, as the float build's `celt_cos_norm` computes it.
pub(super) fn cos_norm(x: f32) -> f32 {
	(f64::from(0.5f32) * std::f64::consts::PI * f64::from(x)).cos() as f32
}

/// libopus's `FLOAT_APPROX` base-2 exponential: a degree-5 polynomial on the fraction, with
/// the integer part added to the exponent bits.
pub(in crate::safe) fn exp2(x: f32) -> f32 {
	const A0: f32 = 9.999_999_4e-1;
	const A1: f32 = 6.931_531e-1;
	const A2: f32 = 2.401_536_1e-1;
	const A3: f32 = 5.582_631_8e-2;
	const A4: f32 = 8.989_34e-3;
	const A5: f32 = 1.877_576_7e-3;
	let integer = floor_int(x);
	if integer < -50 {
		return 0.0;
	}
	let frac = x - integer as f32;
	let poly = A0 + frac * (A1 + frac * (A2 + frac * (A3 + frac * (A4 + frac * A5))));
	let bits = (poly.to_bits() as i32).wrapping_add((integer as u32).wrapping_shl(23) as i32) as u32 & 0x7fff_ffff;
	f32::from_bits(bits)
}

/// libopus's `FLOAT_APPROX` base-2 logarithm: the exponent plus a degree-4 polynomial on the
/// mantissa, normalized into one of eight subranges.
#[expect(clippy::excessive_precision, reason = "libopus's coefficients, verbatim")]
pub(super) fn log2(x: f32) -> f32 {
	const X_NORM: [f32; 8] = [
		1.000000000000000000000000000,
		8.88888895511627197265625e-01,
		8.00000000000000000000000e-01,
		7.27272748947143554687500e-01,
		6.66666686534881591796875e-01,
		6.15384638309478759765625e-01,
		5.71428596973419189453125e-01,
		5.33333361148834228515625e-01,
	];
	const Y_NORM: [f32; 8] = [
		0.0000000000000000000000000000,
		1.699250042438507080078125e-01,
		3.219280838966369628906250e-01,
		4.594316184520721435546875e-01,
		5.849624872207641601562500e-01,
		7.004396915435791015625000e-01,
		8.073549270629882812500000e-01,
		9.068905711174011230468750e-01,
	];
	const A0: f32 = 8.74628424644470214843750000e-02;
	const A1: f32 = 1.357829570770263671875000000000;
	const A2: f32 = -6.3897705078125000000000000e-01;
	const A3: f32 = 4.01971250772476196289062500e-01;
	const A4: f32 = -2.8415444493293762207031250e-01;
	let bits = x.to_bits();
	let integer = (bits >> 23) as i32 - 127;
	let bits = (bits as i32).wrapping_sub(((integer as u32) << 23) as i32) as u32;
	let range = ((bits >> 20) & 0x7) as usize;
	let m = f32::from_bits(bits) * X_NORM[range] - 1.0625;
	let poly = A0 + m * (A1 + m * (A2 + m * (A3 + m * A4)));
	integer as f32 + poly + Y_NORM[range]
}

/// `atan(x) * 2/pi` for `x` in [0, 1], a degree-15 odd polynomial.
#[expect(clippy::excessive_precision, reason = "libopus's coefficients, verbatim")]
fn atan_norm(x: f32) -> f32 {
	const TWO_OVER_PI: f32 = std::f32::consts::FRAC_2_PI;
	const A03: f32 = -3.3331659436225891113281250000e-01;
	const A05: f32 = 1.99627041816711425781250000000e-01;
	const A07: f32 = -1.3976582884788513183593750000e-01;
	const A09: f32 = 9.79423448443412780761718750000e-02;
	const A11: f32 = -5.7773590087890625000000000000e-02;
	const A13: f32 = 2.30401363223791122436523437500e-02;
	const A15: f32 = -4.3554059229791164398193359375e-03;
	let x_sq = x * x;
	TWO_OVER_PI
		* (x + x * x_sq * (A03 + x_sq * (A05 + x_sq * (A07 + x_sq * (A09 + x_sq * (A11 + x_sq * (A13 + x_sq * A15)))))))
}

/// `atan2(y, x) * 2/pi` for nonnegative `y` and `x`, zero when both are tiny.
pub(super) fn atan2p_norm(y: f32, x: f32) -> f32 {
	if x * x + y * y < 1e-18 {
		return 0.0;
	}
	if y < x {
		atan_norm(y / x)
	} else {
		1.0 - atan_norm(x / y)
	}
}

pub(super) use crate::safe::math::floor_int;

/// Multiply two Q15 values with rounding, as the bit-exact `FRAC_MUL16`.
fn frac_mul16(a: i32, b: i32) -> i32 {
	(16384 + i32::from(a as i16) * i32::from(b as i16)) >> 15
}

/// A cos() approximation that is bit-exact on every platform, as the bit allocation needs.
pub(super) fn bitexact_cos(x: i16) -> i16 {
	let x = i32::from(x);
	let x2 = (4096 + x * x) >> 13;
	let x2 = (32767 - x2) + frac_mul16(x2, -7651 + frac_mul16(x2, 8277 + frac_mul16(-626, x2)));
	(1 + x2) as i16
}

/// A bit-exact log2(sin/cos) in Q11.
pub(super) fn bitexact_log2tan(isin: i32, icos: i32) -> i32 {
	let lc = ilog(icos as u32) as i32;
	let ls = ilog(isin as u32) as i32;
	let icos = icos << (15 - lc);
	let isin = isin << (15 - ls);
	(ls - lc) * (1 << 11) + frac_mul16(isin, frac_mul16(isin, -2597) + 7932)
		- frac_mul16(icos, frac_mul16(icos, -2597) + 7932)
}

/// The number of bits needed to represent `value`.
pub(super) fn ilog(value: u32) -> u32 {
	u32::BITS - value.leading_zeros()
}

/// floor(sqrt(value)) with exact integer arithmetic, for a nonzero `value`.
pub(super) fn isqrt32(mut value: u32) -> u32 {
	let mut root = 0;
	let mut shift = (ilog(value) - 1) >> 1;
	let mut bit = 1 << shift;
	loop {
		let t = ((root << 1) + bit) << shift;
		if t <= value {
			root += bit;
			value -= t;
		}
		bit >>= 1;
		if shift == 0 {
			return root;
		}
		shift -= 1;
	}
}

/// The linear congruential generator CELT folds and conceals with.
pub(super) fn lcg_rand(seed: u32) -> u32 {
	seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

/// The generator's output as a signed sample, `(opus_int32)seed>>20`.
pub(super) fn lcg_sample(seed: u32) -> f32 {
	((seed as i32) >> 20) as f32
}
