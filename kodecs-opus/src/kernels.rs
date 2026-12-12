//! Runs safe Rust compiled for wider SIMD than the target's baseline, once the CPU is known to
//! have it: the crate's only `unsafe`.
//!
//! A kernel is the same safe, bounds-checked code as its scalar twin, built a second time with
//! the CPU's features enabled, so its memory accesses are the twin's and carry no contract of
//! their own. Rust never contracts or reassociates floating point, and integers have one
//! result at any width, so the wider build only lets LLVM vectorize and matches the twin bit
//! for bit.
#![cfg_attr(
	target_arch = "x86_64",
	expect(unsafe_code, reason = "the AVX2 call follows feature detection")
)]

/// The instruction set kernels run with. [`Isa::detect`] is the only way to pick one beyond
/// the target's baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Isa(Kind);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
	Baseline,
	#[cfg(target_arch = "x86_64")]
	Avx2,
}

impl Isa {
	/// The target's baseline, which every CPU it runs on has.
	#[cfg_attr(
		not(test),
		expect(dead_code, reason = "tests pin kernels to their scalar twins with it")
	)]
	pub const BASELINE: Self = Self(Kind::Baseline);

	/// The widest instruction set this CPU has that kernels use.
	pub fn detect() -> Self {
		#[cfg(target_arch = "x86_64")]
		if std::arch::is_x86_feature_detected!("avx2") {
			return Self(Kind::Avx2);
		}
		Self(Kind::Baseline)
	}

	/// Run `f`, with what LLVM inlines into it compiled for this instruction set: mark a kernel's
	/// functions `#[inline(always)]` so all of it is.
	#[inline(always)]
	pub fn run<R>(self, f: impl FnOnce() -> R) -> R {
		match self.0 {
			Kind::Baseline => f(),
			// SAFETY: only `detect` makes an `Avx2`, after seeing AVX2 on this CPU.
			#[cfg(target_arch = "x86_64")]
			Kind::Avx2 => unsafe { avx2(f) },
		}
	}
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn avx2<R>(f: impl FnOnce() -> R) -> R {
	f()
}

/// A deterministic pseudo-random sequence in [-1, 1), for kernels' tests.
#[cfg(test)]
pub(crate) fn noise(len: usize, seed: u32) -> Vec<f32> {
	let mut state = seed;
	(0..len)
		.map(|_| {
			state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			(state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
		})
		.collect()
}
