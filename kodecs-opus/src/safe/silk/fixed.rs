//! SILK's fixed-point primitives, from silk/macros.h, SigProc_FIX.h, Inlines.h, log2lin.c,
//! lin2log.c, and sum_sqr_shift.c, as 64-bit targets compile them.
//!
//! Where C may wrap (its `_ovflw` macros, its 64-bit products narrowed to 32 bits, and
//! `silk_SMLABB`), these wrap too, so a hostile packet never panics a build with overflow
//! checks. The variable-Q divisions clamp an `i32::MIN` operand to `-i32::MAX` and saturate a
//! zero divisor, where C is undefined or traps.

/// `(a * (b as i16)) >> 16`.
#[inline(always)]
pub(super) fn smulwb(a: i32, b: i32) -> i32 {
	((i64::from(a) * i64::from(b as i16)) >> 16) as i32
}

/// `a + ((b * (c as i16)) >> 16)`.
#[inline(always)]
pub(in crate::safe) fn smlawb(a: i32, b: i32, c: i32) -> i32 {
	(i64::from(a) + ((i64::from(b) * i64::from(c as i16)) >> 16)) as i32
}

/// `(a * b) >> 16`.
#[inline(always)]
pub(in crate::safe) fn smulww(a: i32, b: i32) -> i32 {
	((i64::from(a) * i64::from(b)) >> 16) as i32
}

/// `a + ((b * c) >> 16)`.
pub(super) fn smlaww(a: i32, b: i32, c: i32) -> i32 {
	(i64::from(a) + ((i64::from(b) * i64::from(c)) >> 16)) as i32
}

/// The product of the low 16 bits of each.
#[inline(always)]
pub(in crate::safe) fn smulbb(a: i32, b: i32) -> i32 {
	i32::from(a as i16) * i32::from(b as i16)
}

/// `a` plus the product of the low 16 bits of `b` and `c`, wrapping.
#[inline(always)]
pub(super) fn smlabb(a: i32, b: i32, c: i32) -> i32 {
	a.wrapping_add(smulbb(b, c))
}

/// The product of the high 16 bits of each, which always fits.
pub(super) fn smultt(a: i32, b: i32) -> i32 {
	(a >> 16) * (b >> 16)
}

/// The high 32 bits of the 64-bit product.
pub(super) fn smmul(a: i32, b: i32) -> i32 {
	((i64::from(a) * i64::from(b)) >> 32) as i32
}

/// Shift right by `shift` (1 to 32), rounding half up. It cannot overflow: the shift leaves room
/// for the rounding bit.
#[inline(always)]
pub(super) fn rshift_round(a: i32, shift: u32) -> i32 {
	if shift == 1 {
		(a >> 1) + (a & 1)
	} else {
		((a >> (shift - 1)) + 1) >> 1
	}
}

/// [`rshift_round`] for 64 bits.
pub(super) fn rshift_round64(a: i64, shift: u32) -> i64 {
	if shift == 1 {
		(a >> 1) + (a & 1)
	} else {
		((a >> (shift - 1)) + 1) >> 1
	}
}

/// Clamp to 16 bits.
#[inline(always)]
pub(super) fn sat16(a: i32) -> i16 {
	a.clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

/// Shift left, saturating the input first so the result cannot wrap.
pub(super) fn lshift_sat32(a: i32, shift: u32) -> i32 {
	a.clamp(i32::MIN >> shift, i32::MAX >> shift) << shift
}

/// SILK's linear congruential generator.
#[inline(always)]
pub(super) fn rand(seed: i32) -> i32 {
	907_633_515_i32.wrapping_add(seed.wrapping_mul(196_314_165))
}

/// Leading zeros of the 32-bit pattern.
#[inline(always)]
pub(super) fn clz32(a: i32) -> i32 {
	(a as u32).leading_zeros() as i32
}

/// Leading zeros, and the 7 bits after the leading one.
fn clz_frac(a: i32) -> (i32, i32) {
	let zeros = clz32(a);
	let frac = (a as u32).rotate_right((24 - zeros).rem_euclid(32) as u32) as i32 & 0x7f;
	(zeros, frac)
}

/// An approximate square root, within 10% for results above 15.
pub(super) fn sqrt_approx(x: i32) -> i32 {
	if x <= 0 {
		return 0;
	}
	let (zeros, frac) = clz_frac(x);
	let mut y = if zeros & 1 != 0 { 32768 } else { 46214 };
	y >>= zeros >> 1;
	smlawb(y, y, smulbb(213, frac))
}

/// Approximately `(a << q) / b`, saturating when `b` is 0.
#[inline(always)]
pub(super) fn div32_varq(a: i32, b: i32, q: i32) -> i32 {
	if b == 0 {
		return match a.signum() {
			1 => i32::MAX,
			-1 => i32::MIN,
			_ => 0,
		};
	}
	// `i32::MIN` has no headroom to normalize into.
	let (a, b) = (a.max(-i32::MAX), b.max(-i32::MAX));
	let a_headroom = clz32(a.wrapping_abs()) - 1;
	let mut a_norm = a << a_headroom;
	let b_headroom = clz32(b.wrapping_abs()) - 1;
	let b_norm = b << b_headroom;
	// The inverse of b, with 14 bits of precision.
	let b_inv = (i32::MAX >> 2) / (b_norm >> 16);
	let mut result = smulwb(a_norm, b_inv);
	// The residual is small, so it may wrap on the way.
	a_norm = a_norm.wrapping_sub(((smmul(b_norm, result) as u32) << 3) as i32);
	result = smlawb(result, a_norm, b_inv);
	let shift = 29 + a_headroom - b_headroom - q;
	if shift < 0 {
		lshift_sat32(result, (-shift) as u32)
	} else if shift < 32 {
		result >> shift
	} else {
		0
	}
}

/// Approximately `(1 << q) / b`, for a positive `q`, saturating when `b` is 0.
#[inline(always)]
pub(super) fn inverse32_varq(b: i32, q: i32) -> i32 {
	if b == 0 {
		return i32::MAX;
	}
	// `i32::MIN` has no headroom to normalize into.
	let b = b.max(-i32::MAX);
	let b_headroom = clz32(b.wrapping_abs()) - 1;
	let b_norm = b << b_headroom;
	let b_inv = (i32::MAX >> 2) / (b_norm >> 16);
	let mut result = b_inv << 16;
	let err = ((1 << 29) - smulwb(b_norm, b_inv)) << 3;
	result = smlaww(result, err, b_inv);
	let shift = 61 - b_headroom - q;
	if shift <= 0 {
		lshift_sat32(result, (-shift) as u32)
	} else if shift < 32 {
		result >> shift
	} else {
		0
	}
}

/// Approximately `2^(x / 128)`.
pub(in crate::safe) fn log2lin(x: i32) -> i32 {
	if x < 0 {
		return 0;
	}
	if x >= 3967 {
		return i32::MAX;
	}
	let out = 1 << (x >> 7);
	let frac = x & 0x7f;
	let parabola = smlawb(frac, smulbb(frac, 128 - frac), -174);
	if x < 2048 {
		out + ((out * parabola) >> 7)
	} else {
		out + (out >> 7) * parabola
	}
}

/// Approximately `128 * log2(x)`.
pub(in crate::safe) fn lin2log(x: i32) -> i32 {
	let (zeros, frac) = clz_frac(x);
	smlawb(frac, frac * (128 - frac), 179) + ((31 - zeros) << 7)
}

/// The energy of `x`, shifted right to fit 32 bits with two bits of headroom, and the shift.
pub(super) fn sum_sqr_shift(x: &[i16]) -> (i32, i32) {
	let len = x.len() as i32;
	let sum = |shift: i32, start: i32| {
		let mut energy = start;
		for pair in x.chunks(2) {
			let mut square = smulbb(pair[0].into(), pair[0].into());
			if let Some(&second) = pair.get(1) {
				square = smlabb(square, second.into(), second.into());
			}
			energy = (energy as u32).wrapping_add((square as u32) >> shift) as i32;
		}
		energy
	};
	// A first pass with the largest shift the length could need, conservatively rounded.
	let shift = 31 - clz32(len);
	let energy = sum(shift, len);
	let shift = 0.max(shift + 3 - clz32(energy));
	(sum(shift, 0), shift)
}

/// Clamp `a` between two limits given in either order.
#[inline(always)]
pub(super) fn limit(a: i32, limit1: i32, limit2: i32) -> i32 {
	let (low, high) = if limit1 > limit2 {
		(limit2, limit1)
	} else {
		(limit1, limit2)
	};
	a.clamp(low, high)
}

/// `a + b`, saturating.
#[inline(always)]
pub(super) fn add_sat32(a: i32, b: i32) -> i32 {
	a.saturating_add(b)
}

/// `silk_ADD_POS_SAT32`: `a + b`, saturating when the sum's sign bit is set, as it is for any
/// negative sum.
pub(super) fn add_pos_sat32(a: i32, b: i32) -> i32 {
	let sum = (a as u32).wrapping_add(b as u32);
	if sum & 0x8000_0000 != 0 { i32::MAX } else { sum as i32 }
}

/// `a + ((b * (c >> 16)) >> 16)`.
#[inline(always)]
pub(super) fn smlawt(a: i32, b: i32, c: i32) -> i32 {
	(i64::from(a) + ((i64::from(b) * i64::from(c >> 16)) >> 16)) as i32
}

#[cfg(test)]
mod test;
