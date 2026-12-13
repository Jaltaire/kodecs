use super::*;

/// Operands at and around every edge 32-bit arithmetic has.
const EDGES: [i32; 13] = [
	i32::MIN,
	i32::MIN + 1,
	-(1 << 30),
	-65_536,
	-32_768,
	-1,
	0,
	1,
	32_767,
	65_536,
	1 << 30,
	i32::MAX - 1,
	i32::MAX,
];

/// Under overflow checks, as tests build, any panic fails the test.
#[test]
fn edges_never_panic() {
	for &a in &EDGES {
		for &b in &EDGES {
			for &c in &EDGES {
				smlabb(a, b, c);
			}
			smultt(a, b);
			for q in [0, 13, 16, 21] {
				div32_varq(a, b, q);
			}
		}
		for shift in 1..=32 {
			rshift_round(a, shift);
		}
		for q in [16, 30, 46, 47, 61] {
			inverse32_varq(a, q);
		}
	}
}

#[test]
fn smlabb_wraps() {
	assert_eq!(smlabb(i32::MAX, 1, 1), i32::MIN);
	assert_eq!(smlabb(i32::MIN, -1, 1), i32::MAX);
	assert_eq!(smultt(i32::MIN, i32::MIN), 1 << 30);
}

#[test]
fn rshift_round_rounds_half_up() {
	assert_eq!(rshift_round(i32::MAX, 1), 1 << 30);
	assert_eq!(rshift_round(i32::MIN, 1), -(1 << 30));
	assert_eq!(rshift_round(5, 1), 3);
	assert_eq!(rshift_round(-5, 1), -2);
	assert_eq!(rshift_round(6, 2), 2);
	assert_eq!(rshift_round(i32::MAX, 32), 0);
}

/// The divisions approximate the exact quotient wherever it fits, `i32::MIN` operands included
/// (as `-i32::MAX`), and saturate a zero divisor.
#[test]
fn divisions_approximate_quotient() {
	for &a in &EDGES {
		for &b in &EDGES {
			for q in [0, 13, 16, 21] {
				let exact = f64::from(a) * f64::from(1u32 << q) / f64::from(b);
				let actual = f64::from(div32_varq(a, b, q));
				if b == 0 {
					assert_eq!(
						actual,
						f64::from(a.signum()) * f64::from(i32::MAX) + f64::from(a.signum().min(0))
					);
				} else if exact.abs() < f64::from(i32::MAX) {
					assert!(
						(actual - exact).abs() <= exact.abs() * 1e-3 + 2.0,
						"{a} / {b} q{q}: {actual} vs {exact}"
					);
				}
			}
		}
	}
	for &b in &EDGES {
		for q in [16, 30, 46, 47] {
			let exact = 2f64.powi(q) / f64::from(b);
			let actual = f64::from(inverse32_varq(b, q));
			if b == 0 {
				assert_eq!(actual, f64::from(i32::MAX));
			} else if exact.abs() < f64::from(i32::MAX) {
				assert!(
					(actual - exact).abs() <= exact.abs() * 1e-3 + 2.0,
					"1 / {b} q{q}: {actual} vs {exact}"
				);
			}
		}
	}
}
