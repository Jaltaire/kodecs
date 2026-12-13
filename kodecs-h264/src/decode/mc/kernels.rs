//! Luma 6-tap interpolation kernels (8.4.2.2.1), four ways: scalar Rust written
//! from the spec's equations; portable Rust the compiler vectorizes for any target; `core::arch`
//! AVX2 intrinsics; and AVX2 naked-function assembly.
//!
//! Every kernel has the same memory contract, which [`super::filter`] states and Verus proves
//! each of this crate's calls through it meets: with `src` at the block's top-left integer
//! sample G, it reads rows -2 to `h + 2` and columns -2 to `w + 2` around the block, and writes
//! `h` rows of `w` bytes from `dst`, `dst_stride` apart. The AVX2 kernels take only `w == 16`.

/// The 6-tap filter (1, -5, 20, 20, -5, 1) at `src[i]`, unrounded: `b1` and `h1` in 8-4 and 8-5.
#[inline(always)]
fn tap6(src: &[u8], at: usize, step: usize) -> i32 {
	let p = |k: usize| i32::from(src[at + k * step - 2 * step]);
	p(0) - 5 * p(1) + 20 * p(2) + 20 * p(3) - 5 * p(4) + p(5)
}

/// `Clip1Y` for 8-bit samples.
#[inline(always)]
fn clip(v: i32) -> u8 {
	v.clamp(0, 255) as u8
}

/// The scalar twins, over slices: `src[origin]` is the block's top-left G.
pub mod scalar {
	use super::{clip, tap6};

	/// The integer samples G.
	pub fn copy(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		for y in 0..h {
			let at = origin + y * src_stride;
			dst[y * dst_stride..y * dst_stride + w].copy_from_slice(&src[at..at + w]);
		}
	}

	/// The horizontal half samples b (8-4, 8-6).
	pub fn h(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		for y in 0..h {
			for x in 0..w {
				dst[y * dst_stride + x] = clip((tap6(src, origin + y * src_stride + x, 1) + 16) >> 5);
			}
		}
	}

	/// The vertical half samples h (8-5, 8-7).
	pub fn v(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		for y in 0..h {
			for x in 0..w {
				dst[y * dst_stride + x] = clip((tap6(src, origin + y * src_stride + x, src_stride) + 16) >> 5);
			}
		}
	}

	/// The center half samples j, from the unrounded horizontal ones (8-8, 8-9).
	pub fn hv(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		for y in 0..h {
			for x in 0..w {
				let at = origin + y * src_stride + x;
				let b1 = |row: usize| tap6(src, at + row * src_stride - 2 * src_stride, 1);
				let j1 = b1(0) - 5 * b1(1) + 20 * b1(2) + 20 * b1(3) - 5 * b1(4) + b1(5);
				dst[y * dst_stride + x] = clip((j1 + 512) >> 10);
			}
		}
	}
}

/// The portable kernels, over slices as the scalar twins are, for every width: each row's
/// samples are fixed-length arrays, so the compiler drops the bounds checks and vectorizes the
/// taps in 16-bit lanes (32-bit for the center's second pass), with the target's baseline SIMD.
pub mod portable {
	/// The unrounded taps of `W` samples from six rows, `rows[k][x]` the `k`th tap of sample `x`.
	#[inline(always)]
	fn taps<const W: usize>(rows: [&[u8; W]; 6]) -> [i16; W] {
		let mut out = [0; W];
		for (x, out) in out.iter_mut().enumerate() {
			let p = |k: usize| i16::from(rows[k][x]);
			*out = (p(0) + p(5)) - 5 * (p(1) + p(4)) + 20 * (p(2) + p(3));
		}
		out
	}

	/// `Clip1Y((v + 16) >> 5)` of each.
	#[inline(always)]
	fn round<const W: usize>(v: [i16; W], out: &mut [u8; W]) {
		for (o, v) in out.iter_mut().zip(v) {
			*o = ((v + 16) >> 5).clamp(0, 255) as u8;
		}
	}

	/// `W` samples from `at`.
	#[inline(always)]
	fn row<const W: usize>(src: &[u8], at: usize) -> &[u8; W] {
		src[at..at + W].try_into().expect("W samples")
	}

	/// `W` samples from `at`, mutably.
	#[inline(always)]
	fn row_mut<const W: usize>(dst: &mut [u8], at: usize) -> &mut [u8; W] {
		(&mut dst[at..at + W]).try_into().expect("W samples")
	}

	fn h_w<const W: usize>(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, h: usize) {
		for y in 0..h {
			let at = origin + y * src_stride - 2;
			let rows = [0, 1, 2, 3, 4, 5].map(|k| row::<W>(src, at + k));
			round(taps(rows), row_mut::<W>(dst, y * dst_stride));
		}
	}

	fn v_w<const W: usize>(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, h: usize) {
		for y in 0..h {
			let at = origin + y * src_stride - 2 * src_stride;
			let rows = [0, 1, 2, 3, 4, 5].map(|k| row::<W>(src, at + k * src_stride));
			round(taps(rows), row_mut::<W>(dst, y * dst_stride));
		}
	}

	fn hv_w<const W: usize>(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, h: usize) {
		// The unrounded horizontal taps b1 of rows -2 to h + 2, each computed once.
		let mut b1 = [[0i16; W]; 21];
		for (r, b1) in b1.iter_mut().enumerate().take(h + 5) {
			let at = origin + r * src_stride - 2 * src_stride - 2;
			*b1 = taps([0, 1, 2, 3, 4, 5].map(|k| row::<W>(src, at + k)));
		}
		for y in 0..h {
			let out = row_mut::<W>(dst, y * dst_stride);
			let rows: &[[i16; W]; 6] = b1[y..y + 6].try_into().expect("six rows");
			for (x, o) in out.iter_mut().enumerate() {
				let p = |k: usize| i32::from(rows[k][x]);
				let j1 = (p(0) + p(5)) - 5 * (p(1) + p(4)) + 20 * (p(2) + p(3));
				*o = ((j1 + 512) >> 10).clamp(0, 255) as u8;
			}
		}
	}

	/// Runs `$f::<w>`, for a width of 4, 8, or 16.
	macro_rules! by_width {
		($f:ident, $w:expr, $($arg:expr),*) => {
			match $w {
				16 => $f::<16>($($arg),*),
				8 => $f::<8>($($arg),*),
				4 => $f::<4>($($arg),*),
				w => unreachable!("no {w}-wide luma block"),
			}
		};
	}

	/// The horizontal half samples b (8-4, 8-6).
	pub fn h(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		by_width!(h_w, w, dst, dst_stride, src, origin, src_stride, h)
	}

	/// The vertical half samples h (8-5, 8-7).
	pub fn v(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		by_width!(v_w, w, dst, dst_stride, src, origin, src_stride, h)
	}

	/// The center half samples j, from the unrounded horizontal ones (8-8, 8-9).
	pub fn hv(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		by_width!(hv_w, w, dst, dst_stride, src, origin, src_stride, h)
	}

	fn average_w<const W: usize>(dst: &mut [u8], dst_stride: usize, a: &[u8], b: &[u8], h: usize) {
		for y in 0..h {
			let out = row_mut::<W>(dst, y * dst_stride);
			let (a, b) = (row::<W>(a, 16 * y), row::<W>(b, 16 * y));
			for x in 0..W {
				out[x] = ((u16::from(a[x]) + u16::from(b[x]) + 1) >> 1) as u8;
			}
		}
	}

	/// `dst = (a + b + 1) >> 1` over `h` rows of `w`, with `a` and `b` 16 apart: luma's widths,
	/// and chroma's 2.
	pub fn average(dst: &mut [u8], dst_stride: usize, a: &[u8], b: &[u8], w: usize, h: usize) {
		match w {
			2 => average_w::<2>(dst, dst_stride, a, b, h),
			w => by_width!(average_w, w, dst, dst_stride, a, b, h),
		}
	}
}

/// The `core::arch` AVX2 kernels, for `w == 16`.
#[cfg(target_arch = "x86_64")]
pub mod intrinsics {
	use core::arch::x86_64::*;

	/// The unrounded 6-tap sum over six 16-sample rows, widened to 16 bits.
	#[inline(always)]
	unsafe fn tap6(p: [*const u8; 6]) -> __m256i {
		// SAFETY: the caller's contract covers 16 bytes at each pointer.
		unsafe {
			let load = |p: *const u8| _mm256_cvtepu8_epi16(_mm_loadu_si128(p.cast()));
			let outer = _mm256_add_epi16(load(p[0]), load(p[5]));
			let inner = _mm256_add_epi16(load(p[2]), load(p[3]));
			let mid = _mm256_add_epi16(load(p[1]), load(p[4]));
			let sum = _mm256_add_epi16(outer, _mm256_mullo_epi16(inner, _mm256_set1_epi16(20)));
			_mm256_sub_epi16(sum, _mm256_mullo_epi16(mid, _mm256_set1_epi16(5)))
		}
	}

	/// Rounds 16 words by `(v + 16) >> 5`, clips them to bytes, and stores them.
	#[inline(always)]
	unsafe fn store_half(dst: *mut u8, v: __m256i) {
		// SAFETY: the caller's contract covers 16 bytes at `dst`.
		unsafe {
			let v = _mm256_srai_epi16::<5>(_mm256_add_epi16(v, _mm256_set1_epi16(16)));
			let packed = _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
			_mm_storeu_si128(dst.cast(), packed);
		}
	}

	/// `dst = (a + b + 1) >> 1` over `h` rows of 16, with `a` and `b` 16 apart.
	///
	/// # Safety
	/// AVX2, and `h` rows of 16 at each pointer.
	#[target_feature(enable = "avx2")]
	pub unsafe fn avg16(dst: *mut u8, dst_stride: usize, a: *const u8, b: *const u8, h: usize) {
		// SAFETY: the caller's contract.
		unsafe {
			for y in 0..h {
				let a = _mm_loadu_si128(a.add(16 * y).cast());
				let b = _mm_loadu_si128(b.add(16 * y).cast());
				_mm_storeu_si128(dst.add(y * dst_stride).cast(), _mm_avg_epu8(a, b));
			}
		}
	}

	/// The horizontal half samples b of a 16-wide block.
	///
	/// # Safety
	/// AVX2, and the module's memory contract.
	#[target_feature(enable = "avx2")]
	pub unsafe fn h16(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the memory contract.
		unsafe {
			for y in 0..h {
				let s = src.add(y * src_stride);
				let p = [s.sub(2), s.sub(1), s, s.add(1), s.add(2), s.add(3)];
				store_half(dst.add(y * dst_stride), tap6(p));
			}
		}
	}

	/// The vertical half samples h of a 16-wide block.
	///
	/// # Safety
	/// AVX2, and the module's memory contract.
	#[target_feature(enable = "avx2")]
	pub unsafe fn v16(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the memory contract.
		unsafe {
			for y in 0..h {
				// Up first: adding first could step past the source's end before stepping back.
				let s = src.sub(2 * src_stride).add(y * src_stride);
				let p = [
					s,
					s.add(src_stride),
					s.add(2 * src_stride),
					s.add(3 * src_stride),
					s.add(4 * src_stride),
					s.add(5 * src_stride),
				];
				store_half(dst.add(y * dst_stride), tap6(p));
			}
		}
	}

	/// The center half samples j of a 16-wide block, sliding a window of six unrounded
	/// horizontal rows down the block.
	///
	/// # Safety
	/// AVX2, and the module's memory contract.
	#[target_feature(enable = "avx2")]
	pub unsafe fn hv16(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the memory contract.
		unsafe {
			let row = |r: usize| {
				// Up first, as in `v16`: row `h + 4` ends at the footprint's last sample.
				let s = src.sub(2 * src_stride).add(r * src_stride);
				tap6([s.sub(2), s.sub(1), s, s.add(1), s.add(2), s.add(3)])
			};
			// The last slot is filled at the top of each row.
			let mut win = [row(0), row(1), row(2), row(3), row(4), _mm256_setzero_si256()];
			// Word pairs (1, -5), (20, 20), and (-5, 1), for vpmaddwd.
			let c01 = _mm256_set1_epi32(((-5i32) << 16) | 1);
			let c23 = _mm256_set1_epi32((20 << 16) | 20);
			let c45 = _mm256_set1_epi32((1 << 16) | 0xfffb);
			let round = _mm256_set1_epi32(512);
			for y in 0..h {
				win[5] = row(y + 5);
				let pair = |a: __m256i, b: __m256i, c: __m256i| {
					(
						_mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), c),
						_mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), c),
					)
				};
				let (lo0, hi0) = pair(win[0], win[1], c01);
				let (lo1, hi1) = pair(win[2], win[3], c23);
				let (lo2, hi2) = pair(win[4], win[5], c45);
				let lo = _mm256_srai_epi32::<10>(_mm256_add_epi32(
					_mm256_add_epi32(lo0, lo1),
					_mm256_add_epi32(lo2, round),
				));
				let hi = _mm256_srai_epi32::<10>(_mm256_add_epi32(
					_mm256_add_epi32(hi0, hi1),
					_mm256_add_epi32(hi2, round),
				));
				let words = _mm256_packs_epi32(lo, hi);
				let packed = _mm_packus_epi16(_mm256_castsi256_si128(words), _mm256_extracti128_si256::<1>(words));
				_mm_storeu_si128(dst.add(y * dst_stride).cast(), packed);
				win = [win[1], win[2], win[3], win[4], win[5], win[5]];
			}
		}
	}
}

/// The hand-written AVX2 kernels, for `w == 16`, in the System V calling convention.
///
/// Naked functions rather than `global_asm!`: Rust mangles their symbols per crate version, so two
/// semver-incompatible copies of this crate link into one binary.
///
/// # Safety
/// Each needs AVX2, the module's memory contract, and `h > 0`: a loop runs its first row before
/// testing the count.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
pub mod asm {
	// rdi = dst, rsi = dst_stride, rdx = src (the block's G), rcx = src_stride, r8 = h > 0.
	// ymm15 = 20 and ymm14 = 5 in each word throughout.
	//
	// The kernels' shared steps, spliced in as text: assembler `.macro`s would collide by name with
	// another copy of this crate's in one assembler input, as under fat LTO.
	macro_rules! constants {
		() => {
			"
		mov eax, 20
		vmovd xmm15, eax
		vpbroadcastw ymm15, xmm15
		mov eax, 5
		vmovd xmm14, eax
		vpbroadcastw ymm14, xmm14"
		};
	}

	// `$out` = the unrounded 6-tap sum of the 16-wide rows at `$p0` to `$p5`, in words:
	// E + J + 20 (G + H) - 5 (F + I). Clobbers ymm8 and ymm9.
	macro_rules! tap6 {
		($out:literal, $p0:literal, $p1:literal, $p2:literal, $p3:literal, $p4:literal, $p5:literal) => {
			concat!(
				"vpmovzxbw ",
				$out,
				", xmmword ptr ",
				$p0,
				"\n",
				"vpmovzxbw ymm8, xmmword ptr ",
				$p5,
				"\n",
				"vpaddw ",
				$out,
				", ",
				$out,
				", ymm8\n",
				"vpmovzxbw ymm8, xmmword ptr ",
				$p2,
				"\n",
				"vpmovzxbw ymm9, xmmword ptr ",
				$p3,
				"\n",
				"vpaddw ymm8, ymm8, ymm9\n",
				"vpmullw ymm8, ymm8, ymm15\n",
				"vpaddw ",
				$out,
				", ",
				$out,
				", ymm8\n",
				"vpmovzxbw ymm8, xmmword ptr ",
				$p1,
				"\n",
				"vpmovzxbw ymm9, xmmword ptr ",
				$p4,
				"\n",
				"vpaddw ymm8, ymm8, ymm9\n",
				"vpmullw ymm8, ymm8, ymm14\n",
				"vpsubw ",
				$out,
				", ",
				$out,
				", ymm8",
			)
		};
	}

	// Rounds ymm0 by (v + 16) >> 5, clips it to bytes, and stores 16 at [rdi].
	macro_rules! store_half {
		() => {
			"
		vpaddw ymm0, ymm0, ymm13
		vpsraw ymm0, ymm0, 5
		vextracti128 xmm1, ymm0, 1
		vpackuswb xmm0, xmm0, xmm1
		vmovdqu xmmword ptr [rdi], xmm0"
		};
	}

	/// The horizontal half samples b of a 16-wide block.
	///
	/// # Safety
	/// AVX2, the module's memory contract, and `h > 0`.
	pub unsafe fn h16(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the caller's contract is the kernel's.
		unsafe { h16_avx2(dst, dst_stride, src, src_stride, h) }
	}

	#[unsafe(naked)]
	unsafe extern "sysv64" fn h16_avx2(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		core::arch::naked_asm!(
			constants!(),
			r#"
		mov eax, 16
		vmovd xmm13, eax
		vpbroadcastw ymm13, xmm13
	2:
		"#,
			tap6!("ymm0", "[rdx-2]", "[rdx-1]", "[rdx]", "[rdx+1]", "[rdx+2]", "[rdx+3]"),
			store_half!(),
			r#"
		add rdx, rcx
		add rdi, rsi
		dec r8
		jnz 2b
		vzeroupper
		ret
	"#,
		)
	}

	/// The vertical half samples h of a 16-wide block.
	///
	/// # Safety
	/// AVX2, the module's memory contract, and `h > 0`.
	pub unsafe fn v16(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the caller's contract is the kernel's.
		unsafe { v16_avx2(dst, dst_stride, src, src_stride, h) }
	}

	#[unsafe(naked)]
	unsafe extern "sysv64" fn v16_avx2(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		core::arch::naked_asm!(
			constants!(),
			r#"
		mov eax, 16
		vmovd xmm13, eax
		vpbroadcastw ymm13, xmm13
		// r9 = row -2, r10 = 3 * stride, r11 = row 2.
		mov r9, rdx
		sub r9, rcx
		sub r9, rcx
		lea r10, [rcx + rcx*2]
	2:
		lea r11, [r9 + rcx*4]
		"#,
			tap6!(
				"ymm0",
				"[r9]",
				"[r9+rcx]",
				"[r9+rcx*2]",
				"[r9+r10]",
				"[r11]",
				"[r11+rcx]"
			),
			store_half!(),
			r#"
		add r9, rcx
		add rdi, rsi
		dec r8
		jnz 2b
		vzeroupper
		ret
	"#,
		)
	}

	/// The center half samples j of a 16-wide block.
	///
	/// # Safety
	/// AVX2, the module's memory contract, and `h > 0`.
	pub unsafe fn hv16(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the caller's contract is the kernel's.
		unsafe { hv16_avx2(dst, dst_stride, src, src_stride, h) }
	}

	// ymm0 to ymm5 hold the unrounded horizontal sums of rows y - 2 to y + 3.
	#[unsafe(naked)]
	unsafe extern "sysv64" fn hv16_avx2(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		core::arch::naked_asm!(
			constants!(),
			r#"
		// Word pairs (1, -5), (20, 20), and (-5, 1), and 512 in each dword.
		mov eax, 0xfffb0001
		vmovd xmm13, eax
		vpbroadcastd ymm13, xmm13
		mov eax, 0x00140014
		vmovd xmm12, eax
		vpbroadcastd ymm12, xmm12
		mov eax, 0x0001fffb
		vmovd xmm11, eax
		vpbroadcastd ymm11, xmm11
		mov eax, 512
		vmovd xmm10, eax
		vpbroadcastd ymm10, xmm10
		// r9 walks the rows, from row -2.
		mov r9, rdx
		sub r9, rcx
		sub r9, rcx
		"#,
			tap6!("ymm0", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
			"add r9, rcx",
			tap6!("ymm1", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
			"add r9, rcx",
			tap6!("ymm2", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
			"add r9, rcx",
			tap6!("ymm3", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
			"add r9, rcx",
			tap6!("ymm4", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
			r#"
		add r9, rcx
	2:
		"#,
			tap6!("ymm5", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
			r#"
		add r9, rcx
		vpunpcklwd ymm6, ymm0, ymm1
		vpmaddwd ymm6, ymm6, ymm13
		vpunpckhwd ymm7, ymm0, ymm1
		vpmaddwd ymm7, ymm7, ymm13
		vpunpcklwd ymm8, ymm2, ymm3
		vpmaddwd ymm8, ymm8, ymm12
		vpaddd ymm6, ymm6, ymm8
		vpunpckhwd ymm8, ymm2, ymm3
		vpmaddwd ymm8, ymm8, ymm12
		vpaddd ymm7, ymm7, ymm8
		vpunpcklwd ymm8, ymm4, ymm5
		vpmaddwd ymm8, ymm8, ymm11
		vpaddd ymm6, ymm6, ymm8
		vpunpckhwd ymm8, ymm4, ymm5
		vpmaddwd ymm8, ymm8, ymm11
		vpaddd ymm7, ymm7, ymm8
		vpaddd ymm6, ymm6, ymm10
		vpaddd ymm7, ymm7, ymm10
		vpsrad ymm6, ymm6, 10
		vpsrad ymm7, ymm7, 10
		vpackssdw ymm6, ymm6, ymm7
		vextracti128 xmm7, ymm6, 1
		vpackuswb xmm6, xmm6, xmm7
		vmovdqu xmmword ptr [rdi], xmm6
		vmovdqa ymm0, ymm1
		vmovdqa ymm1, ymm2
		vmovdqa ymm2, ymm3
		vmovdqa ymm3, ymm4
		vmovdqa ymm4, ymm5
		add rdi, rsi
		dec r8
		jnz 2b
		vzeroupper
		ret
	"#,
		)
	}
}
