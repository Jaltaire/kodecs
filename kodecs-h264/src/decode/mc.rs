//! Luma motion compensation (8.4.2.2.1): the call site Verus proves meets the kernels' memory
//! contract for every motion vector, including ones pointing far outside the picture.

#[cfg(all(any(test, fuzzing), not(verus_keep_ghost)))]
pub mod fuzz;
pub mod kernels;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Samples of padding around a [`Plane`], replicating its edges: blocks whose filter footprint
/// stays inside it read the plane directly, and the rest go through edge emulation.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const PAD: usize = 32;

/// The widest picture any level allows, in samples: 16 * 1055 (see `Sps::lemma_dpb_bounded`).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(not(verus_keep_ghost), expect(dead_code, reason = "only the proofs read it"))]
pub const MAX_DIM: usize = 16880;

/// Which motion compensation kernels a `Kernels` table, and so a decoder, runs.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Set {
	/// The scalar twins alone, written from the spec's equations.
	Scalar,
	/// Portable Rust the compiler vectorizes, for every width.
	Portable,
	/// `core::arch` AVX2 intrinsics.
	Intrinsics,
	/// Hand-written AVX2 assembly.
	Asm,
}

/// A 16-wide luma filter: `(dst, dst_stride, src, src_stride, h)`, with `src` at the block's
/// top-left integer sample G, under the memory contract [`kernels`] states.
pub type Filter16 = unsafe fn(*mut u8, usize, *const u8, usize, usize);

/// `dst = (a + b + 1) >> 1` over `h` rows of 16: `(dst, dst_stride, a, b, h)`, with `a` and `b`
/// 16 apart.
pub type Average16 = unsafe fn(*mut u8, usize, *const u8, *const u8, usize);

/// The kernels this CPU runs, chosen once: a table of function pointers, each with a portable
/// twin the safe wrappers run where the entry is empty or the block is narrower than 16 (the
/// scalar twin in [`Set::Scalar`]).
// Opaque to Verus, which has no function pointer types: the proofs reach the kernels only
// through `filter` and `blend`, whose contracts they state.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verifier::external_derive(Debug))]
#[derive(Debug)]
pub struct Kernels {
	#[cfg_attr(
		not(any(test, fuzzing)),
		expect(dead_code, reason = "the tests and fuzzers name the set that failed")
	)]
	set: Set,
	/// Whether the narrow blocks and empty entries run the portable kernels, not the scalar ones.
	portable: bool,
	h16: Option<Filter16>,
	v16: Option<Filter16>,
	hv16: Option<Filter16>,
	avg16: Option<Average16>,
}

/// Which samples a kernel computes (Table 8-12's G, b, h, and j).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
	/// The integer samples G.
	Copy,
	/// The horizontal half samples b.
	H,
	/// The vertical half samples h.
	V,
	/// The center half samples j.
	Hv,
}

/// A reference picture's plane, padded by [`PAD`] samples of its replicated edges.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone)]
pub struct Plane {
	/// The samples, `stride` per row, `height + 2 * PAD` rows.
	pub data: Vec<u8>,
	/// The picture's width in samples.
	pub width: usize,
	/// The picture's height in samples.
	pub height: usize,
	/// `width + 2 * PAD`.
	pub stride: usize,
}

#[cfg(verus_keep_ghost)]
verus! {

/// The memory contract every kernel relies on: with `origin` the top-left of the filter's
/// footprint (two rows above and two columns left of the block), the `h + 5` rows of `w + 5`
/// samples from it are inside `src`, and the `h` rows of `w` from `dst` inside `dst`.
pub open spec fn contract(dst_len: nat, dst_stride: nat, src_len: nat, origin: nat, src_stride: nat, w: nat, h: nat) -> bool {
	&&& w == 4 || w == 8 || w == 16
	&&& 1 <= h <= 16
	&&& dst_stride >= w
	&&& origin + (h + 4) * src_stride + w + 5 <= src_len
	&&& (h - 1) * dst_stride + w <= dst_len
}

impl Plane {
	/// The layout every [`Plane`] keeps.
	pub open spec fn wf(&self) -> bool {
		&&& 1 <= self.width <= MAX_DIM
		&&& 1 <= self.height <= MAX_DIM
		&&& self.stride == self.width + 2 * PAD
		&&& self.data.len() == self.stride * (self.height + 2 * PAD)
	}
}

} // verus!

/// Runs one kernel over a block: the only call into the `unsafe` kernels, whose memory
/// contract its precondition states.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		contract(old(dst).len() as nat, dst_stride as nat, src.len() as nat, origin as nat, src_stride as nat, w as nat, h as nat),
	ensures
		final(dst).len() == old(dst).len(),
))]
#[expect(
	clippy::too_many_arguments,
	reason = "the kernels' memory contract, spelled out for the proof"
)]
pub fn filter(
	kernels: &Kernels,
	kind: Filter,
	dst: &mut [u8],
	dst_stride: usize,
	src: &[u8],
	origin: usize,
	src_stride: usize,
	w: usize,
	h: usize,
) {
	kernels.filter(kind, dst, dst_stride, src, origin, src_stride, w, h)
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Plane {
	/// A zeroed `width` by `height` plane.
	// Trusted: `vec!` sizes it exactly, which Verus's model of `vec!` cannot see.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(p =>
		requires
			1 <= width <= MAX_DIM,
			1 <= height <= MAX_DIM,
		ensures
			p.wf(),
	))]
	pub fn new(width: usize, height: usize) -> Plane {
		let stride = width + 2 * PAD;
		let rows = height + 2 * PAD;
		Plane {
			data: vec![0; stride * rows],
			width,
			height,
			stride,
		}
	}

	/// Fills the padding by replicating the picture's edge samples, as a reference picture's
	/// out-of-picture samples read (8-228, 8-229).
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			final(self).width == old(self).width,
			final(self).height == old(self).height,
	))]
	pub fn extend(&mut self) {
		let stride = self.stride;
		let mut row: usize = PAD;
		// Each picture row's side padding, from its first and last samples.
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				self.width == old(self).width,
				self.height == old(self).height,
				stride == self.stride,
				PAD <= row <= PAD + self.height,
			decreases PAD + self.height - row,
		))]
		while row < PAD + self.height {
			proof! {
				assert((row + 1) * stride <= self.data.len()) by (nonlinear_arith)
					requires
						row < self.height + 2 * PAD,
						self.data.len() == stride * (self.height + 2 * PAD),
				;
				assert((row + 1) * stride == row * stride + stride) by (nonlinear_arith);
			}
			let at = row * stride;
			let left = self.data[at + PAD];
			let right = self.data[at + PAD + self.width - 1];
			fill(&mut self.data, at, PAD, left);
			fill(&mut self.data, at + PAD + self.width, PAD, right);
			row += 1;
		}
		// The rows above and below repeat the first and last padded rows whole.
		proof! {
			assert((PAD + self.height - 1) * stride <= self.data.len()) by (nonlinear_arith)
				requires
					self.height >= 1,
					self.data.len() == stride * (self.height + 2 * PAD),
			;
		}
		let first = PAD * stride;
		let last = (PAD + self.height - 1) * stride;
		let mut k: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				self.width == old(self).width,
				self.height == old(self).height,
				stride == self.stride,
				first == PAD * stride,
				last == (PAD + self.height - 1) * stride,
				k <= PAD,
			decreases PAD - k,
		))]
		while k < PAD {
			proof! {
				assert((PAD + self.height + k + 1) * stride <= self.data.len()) by (nonlinear_arith)
					requires
						k < PAD,
						self.data.len() == stride * (self.height + 2 * PAD),
				;
				assert((PAD + self.height + k) * stride + stride == (PAD + self.height + k + 1) * stride)
					by (nonlinear_arith);
				assert(k * stride + stride <= first) by (nonlinear_arith)
					requires
						k < PAD,
						first == PAD * stride,
				;
				assert(last + stride <= self.data.len()) by (nonlinear_arith)
					requires
						self.height >= 1,
						last == (PAD + self.height - 1) * stride,
						self.data.len() == stride * (self.height + 2 * PAD),
				;
				assert(first + stride <= self.data.len()) by (nonlinear_arith)
					requires
						self.height >= 1,
						first == PAD * stride,
						self.data.len() == stride * (self.height + 2 * PAD),
				;
			}
			copy_row(&mut self.data, first, k * stride, stride);
			copy_row(&mut self.data, last, (PAD + self.height + k) * stride, stride);
			k += 1;
		}
	}
}

/// Sets `len` bytes from `at` to `v`.
// Trusted: a safe slice fill, opaque to Verus, which can't change the vector's length.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		at + len <= old(data).len(),
	ensures
		final(data).len() == old(data).len(),
))]
#[expect(clippy::ptr_arg, reason = "Verus states the vector's length, not a slice's")]
fn fill(data: &mut Vec<u8>, at: usize, len: usize, v: u8) {
	data[at..at + len].fill(v);
}

/// Copies `len` bytes from `from` to `to`.
// Trusted: a safe `copy_within`, opaque to Verus, which can't change the vector's length.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		from + len <= old(data).len(),
		to + len <= old(data).len(),
	ensures
		final(data).len() == old(data).len(),
))]
#[expect(clippy::ptr_arg, reason = "Verus states the vector's length, not a slice's")]
fn copy_row(data: &mut Vec<u8>, from: usize, to: usize, len: usize) {
	data.copy_within(from..from + len, to);
}

/// The footprint every prediction reads, one wider and taller than a kernel's for the quarter
/// samples that average with a neighbor's half sample: `(w + 6)` by `(h + 6)`, at most 22.
#[cfg_attr(verus_keep_ghost, verus_verify)]
const SCRATCH_STRIDE: usize = 22;

/// Predicts a `w` by `h` luma block at (`x`, `y`) in the current picture, displaced by the
/// quarter-sample motion vector (`mvx`, `mvy`), into `dst` with rows `dst_stride` apart.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		plane.wf(),
		w == 4 || w == 8 || w == 16,
		h == 4 || h == 8 || h == 16,
		x <= MAX_DIM,
		y <= MAX_DIM,
		dst_stride >= w,
		(h - 1) * dst_stride + w <= old(dst).len(),
	ensures
		final(dst).len() == old(dst).len(),
))]
#[expect(
	clippy::too_many_arguments,
	reason = "the kernels' memory contract, spelled out for the proof"
)]
pub fn predict(
	kernels: &Kernels,
	dst: &mut [u8],
	dst_stride: usize,
	plane: &Plane,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mvx: i32,
	mvy: i32,
) {
	let (dx, fx) = split(mvx);
	let (dy, fy) = split(mvy);
	// The footprint's top-left, two samples above and left of the block.
	let x0 = x as i64 + dx - 2;
	let y0 = y as i64 + dy - 2;
	let steps = plan(fx, fy);
	let pad = PAD as i64;
	if x0 >= -pad
		&& y0 >= -pad
		&& x0 + w as i64 + 6 <= plane.width as i64 + pad
		&& y0 + h as i64 + 6 <= plane.height as i64 + pad
	{
		let ox = (x0 + pad) as usize;
		let oy = (y0 + pad) as usize;
		proof! {
			assert(oy * plane.stride + ox + (h + 5) * plane.stride + w + 6 <= plane.data.len())
				by (nonlinear_arith)
				requires
					ox + w + 6 <= plane.stride,
					oy + h + 6 <= plane.height + 2 * PAD,
					plane.data.len() == plane.stride * (plane.height + 2 * PAD),
			;
		}
		apply(
			kernels,
			dst,
			dst_stride,
			plane.data.as_slice(),
			oy * plane.stride + ox,
			plane.stride,
			w,
			h,
			steps,
		);
	} else {
		let mut scratch = [0u8; SCRATCH_STRIDE * SCRATCH_STRIDE];
		emulate(&mut scratch, plane, x0, y0, w + 6, h + 6);
		proof! {
			assert((h + 5) * SCRATCH_STRIDE + w + 6 <= SCRATCH_STRIDE * SCRATCH_STRIDE) by (nonlinear_arith)
				requires
					h <= 16,
					w <= 16,
			;
		}
		apply(kernels, dst, dst_stride, &scratch, 0, SCRATCH_STRIDE, w, h, steps);
	}
}

/// Splits a quarter-sample vector component into its integer part, floored, and its fraction.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
	ensures
		-0x2000_0000 <= r.0 < 0x2000_0000,
		r.1 < 4,
))]
fn split(v: i32) -> (i64, u8) {
	// Shifted to be non-negative, where division floors.
	let biased = v as i64 + 0x8000_0000;
	(biased / 4 - 0x2000_0000, (biased % 4) as u8)
}

/// One kernel's output: which, from the footprint shifted by (`dx`, `dy`).
type Step = (Filter, usize, usize);

/// The kernels a fractional position needs: one, or two whose outputs average (8-10 to 8-21,
/// Table 8-12).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
	requires
		fx < 4,
		fy < 4,
	ensures
		r.0.1 <= 1 && r.0.2 <= 1,
		r.1 matches Some(s) ==> s.1 <= 1 && s.2 <= 1,
))]
pub(super) fn plan(fx: u8, fy: u8) -> (Step, Option<Step>) {
	match (fx, fy) {
		(0, 0) => ((Filter::Copy, 0, 0), None),
		(2, 0) => ((Filter::H, 0, 0), None),
		(0, 2) => ((Filter::V, 0, 0), None),
		(2, 2) => ((Filter::Hv, 0, 0), None),
		(1, 0) => ((Filter::Copy, 0, 0), Some((Filter::H, 0, 0))),
		(3, 0) => ((Filter::Copy, 1, 0), Some((Filter::H, 0, 0))),
		(0, 1) => ((Filter::Copy, 0, 0), Some((Filter::V, 0, 0))),
		(0, 3) => ((Filter::Copy, 0, 1), Some((Filter::V, 0, 0))),
		(2, 1) => ((Filter::H, 0, 0), Some((Filter::Hv, 0, 0))),
		(2, 3) => ((Filter::H, 0, 1), Some((Filter::Hv, 0, 0))),
		(1, 2) => ((Filter::V, 0, 0), Some((Filter::Hv, 0, 0))),
		(3, 2) => ((Filter::V, 1, 0), Some((Filter::Hv, 0, 0))),
		(1, 1) => ((Filter::H, 0, 0), Some((Filter::V, 0, 0))),
		(3, 1) => ((Filter::H, 0, 0), Some((Filter::V, 1, 0))),
		(1, 3) => ((Filter::H, 0, 1), Some((Filter::V, 0, 0))),
		_ => ((Filter::H, 0, 1), Some((Filter::V, 1, 0))),
	}
}

/// Runs a plan's kernels over the `(w + 6)` by `(h + 6)` footprint at `origin` in `src`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		w == 4 || w == 8 || w == 16,
		h == 4 || h == 8 || h == 16,
		dst_stride >= w,
		(h - 1) * dst_stride + w <= old(dst).len(),
		origin + (h + 5) * stride + w + 6 <= src.len(),
		steps.0.1 <= 1 && steps.0.2 <= 1,
		steps.1 matches Some(s) ==> s.1 <= 1 && s.2 <= 1,
	ensures
		final(dst).len() == old(dst).len(),
))]
#[expect(
	clippy::too_many_arguments,
	reason = "the kernels' memory contract, spelled out for the proof"
)]
pub(super) fn apply(
	kernels: &Kernels,
	dst: &mut [u8],
	dst_stride: usize,
	src: &[u8],
	origin: usize,
	stride: usize,
	w: usize,
	h: usize,
	steps: (Step, Option<Step>),
) {
	let ((kind, dx, dy), second) = steps;
	proof! {
		assert(origin + dy * stride + dx + (h + 4) * stride + w + 5 <= src.len()) by (nonlinear_arith)
			requires
				dx <= 1,
				dy <= 1,
				origin + (h + 5) * stride + w + 6 <= src.len(),
		;
	}
	match second {
		None => filter(
			kernels,
			kind,
			dst,
			dst_stride,
			src,
			origin + dy * stride + dx,
			stride,
			w,
			h,
		),
		Some((kind2, dx2, dy2)) => {
			let mut a = [0u8; 256];
			let mut b = [0u8; 256];
			proof! {
				assert((h - 1) * 16 + w <= 256) by (nonlinear_arith)
					requires
						h <= 16,
						w <= 16,
				;
				assert(origin + dy2 * stride + dx2 + (h + 4) * stride + w + 5 <= src.len())
					by (nonlinear_arith)
					requires
						dx2 <= 1,
						dy2 <= 1,
						origin + (h + 5) * stride + w + 6 <= src.len(),
				;
			}
			filter(kernels, kind, &mut a, 16, src, origin + dy * stride + dx, stride, w, h);
			filter(
				kernels,
				kind2,
				&mut b,
				16,
				src,
				origin + dy2 * stride + dx2,
				stride,
				w,
				h,
			);
			blend(kernels, dst, dst_stride, &a, &b, w, h);
		}
	}
}

/// Copies the `w` by `h` footprint at (`x0`, `y0`), which may lie anywhere, into `scratch`
/// with [`SCRATCH_STRIDE`], clamping each coordinate into the picture as 8-228 and 8-229 do.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		plane.wf(),
		-0x4000_0000 <= x0 <= 0x4000_0000,
		-0x4000_0000 <= y0 <= 0x4000_0000,
		w <= SCRATCH_STRIDE,
		h <= SCRATCH_STRIDE,
))]
fn emulate(scratch: &mut [u8; SCRATCH_STRIDE * SCRATCH_STRIDE], plane: &Plane, x0: i64, y0: i64, w: usize, h: usize) {
	let mut r: usize = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			plane.wf(),
			-0x4000_0000 <= x0 <= 0x4000_0000,
			-0x4000_0000 <= y0 <= 0x4000_0000,
			w <= SCRATCH_STRIDE,
			h <= SCRATCH_STRIDE,
			r <= h,
		decreases h - r,
	))]
	while r < h {
		let sy = clamp_i64(y0 + r as i64, plane.height);
		let mut c: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				plane.wf(),
				-0x4000_0000 <= x0 <= 0x4000_0000,
				w <= SCRATCH_STRIDE,
				h <= SCRATCH_STRIDE,
				r < h,
				c <= w,
				sy < plane.height,
			decreases w - c,
		))]
		while c < w {
			let sx = clamp_i64(x0 + c as i64, plane.width);
			proof! {
				assert((sy + PAD) * plane.stride + sx + PAD < plane.data.len()) by (nonlinear_arith)
					requires
						sy < plane.height,
						sx < plane.width,
						plane.stride == plane.width + 2 * PAD,
						plane.data.len() == plane.stride * (plane.height + 2 * PAD),
				;
				assert(r * SCRATCH_STRIDE + c < SCRATCH_STRIDE * SCRATCH_STRIDE) by (nonlinear_arith)
					requires
						r < SCRATCH_STRIDE,
						c < SCRATCH_STRIDE,
				;
			}
			scratch[r * SCRATCH_STRIDE + c] = plane.data[(sy + PAD) * plane.stride + sx + PAD];
			c += 1;
		}
		r += 1;
	}
}

/// `Clip3(0, len - 1, i)`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
	requires
		1 <= len <= MAX_DIM,
	ensures
		r < len,
))]
fn clamp_i64(i: i64, len: usize) -> usize {
	if i < 0 {
		0
	} else if i >= len as i64 {
		len - 1
	} else {
		i as usize
	}
}

/// `dst = (a + b + 1) >> 1` over a block, with `a` and `b` 16 apart: [`average`], or its SIMD
/// twin for 16-wide blocks.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		1 <= h <= 16,
		w <= 16,
		dst_stride >= w,
		(h - 1) * dst_stride + w <= old(dst).len(),
		a.len() == 256,
		b.len() == 256,
	ensures
		final(dst).len() == old(dst).len(),
))]
pub fn blend(kernels: &Kernels, dst: &mut [u8], dst_stride: usize, a: &[u8], b: &[u8], w: usize, h: usize) {
	kernels.blend(dst, dst_stride, a, b, w, h)
}

/// `dst = (a + b + 1) >> 1` over a block, with `a` and `b` 16 apart.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		1 <= h <= 16,
		w <= 16,
		dst_stride >= w,
		(h - 1) * dst_stride + w <= old(dst).len(),
		a.len() == 256,
		b.len() == 256,
	ensures
		final(dst).len() == old(dst).len(),
))]
fn average(dst: &mut [u8], dst_stride: usize, a: &[u8], b: &[u8], w: usize, h: usize) {
	let mut y: usize = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			1 <= h <= 16,
			w <= 16,
			dst_stride >= w,
			(h - 1) * dst_stride + w <= dst.len(),
			dst.len() == old(dst).len(),
			a.len() == 256,
			b.len() == 256,
			y <= h,
		decreases h - y,
	))]
	while y < h {
		let mut x: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				1 <= h <= 16,
				w <= 16,
				dst_stride >= w,
				(h - 1) * dst_stride + w <= dst.len(),
				dst.len() == old(dst).len(),
				a.len() == 256,
				b.len() == 256,
				y < h,
				x <= w,
			decreases w - x,
		))]
		while x < w {
			proof! {
				assert(y * dst_stride + x < dst.len()) by (nonlinear_arith)
					requires
						y < h,
						x < w,
						(h - 1) * dst_stride + w <= dst.len(),
				;
				assert(y * 16 + x < 256) by (nonlinear_arith)
					requires
						y < 16,
						x < 16,
				;
			}
			let i = y * 16 + x;
			dst[y * dst_stride + x] = ((a[i] as u16 + b[i] as u16 + 1) >> 1) as u8;
			x += 1;
		}
		y += 1;
	}
}

impl Kernels {
	/// The table of set `set`, when this CPU runs it.
	pub fn new(set: Set) -> Option<Self> {
		let scalar = Self {
			set,
			portable: set != Set::Scalar,
			h16: None,
			v16: None,
			hv16: None,
			avg16: None,
		};
		match set {
			Set::Scalar | Set::Portable => Some(scalar),
			#[cfg(target_arch = "x86_64")]
			Set::Intrinsics if std::is_x86_feature_detected!("avx2") => Some(Self {
				h16: Some(kernels::intrinsics::h16),
				v16: Some(kernels::intrinsics::v16),
				hv16: Some(kernels::intrinsics::hv16),
				avg16: Some(kernels::intrinsics::avg16),
				..scalar
			}),
			#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
			Set::Asm if std::is_x86_feature_detected!("avx2") => Some(Self {
				h16: Some(kernels::asm::h16),
				v16: Some(kernels::asm::v16),
				hv16: Some(kernels::asm::hv16),
				avg16: Some(kernels::intrinsics::avg16),
				..scalar
			}),
			_ => None,
		}
	}

	/// The fastest kernels this CPU runs: one choice at startup, never a fallback per call.
	pub fn detect() -> Self {
		[Set::Asm, Set::Intrinsics, Set::Portable]
			.into_iter()
			.find_map(Self::new)
			.expect("the portable kernels run everywhere")
	}

	/// [`blend`]'s body, outside Verus. Verus proves every call in this crate meets `blend`'s
	/// precondition, but Rust erases it, so the check guards callers Verus never saw.
	fn blend(&self, dst: &mut [u8], dst_stride: usize, a: &[u8], b: &[u8], w: usize, h: usize) {
		assert!(
			(1..=16).contains(&h) && w <= 16 && dst_stride >= w && fits(dst.len(), dst_stride, w, h),
			"blend outside its contract"
		);
		assert!(a.len() >= 16 * h && b.len() >= 16 * h, "blend outside its contract");
		if let (16, Some(avg16)) = (w, self.avg16) {
			// SAFETY: the checks above cover `h` rows of 16 in `dst`, `a`, and `b`, and
			// `Kernels::new` fills the entry only when this CPU runs it.
			unsafe { avg16(dst.as_mut_ptr(), dst_stride, a.as_ptr(), b.as_ptr(), h) };
			return;
		}
		if self.portable {
			kernels::portable::average(dst, dst_stride, a, b, w, h);
		} else {
			average(dst, dst_stride, a, b, w, h);
		}
	}

	/// [`filter`]'s body, outside Verus. Verus proves every call in this crate meets
	/// [`contract`], but Rust erases it, so the check guards callers Verus never saw.
	#[expect(clippy::too_many_arguments, reason = "the kernels' contract, spelled out")]
	fn filter(
		&self,
		kind: Filter,
		dst: &mut [u8],
		dst_stride: usize,
		src: &[u8],
		origin: usize,
		src_stride: usize,
		w: usize,
		h: usize,
	) {
		// origin + (h + 4) * src_stride + w + 5 <= src.len()
		let footprint = (h + 4)
			.checked_mul(src_stride)
			.and_then(|rows| rows.checked_add(origin))
			.and_then(|last| last.checked_add(w + 5))
			.is_some_and(|end| end <= src.len());
		assert!(
			matches!(w, 4 | 8 | 16)
				&& (1..=16).contains(&h)
				&& dst_stride >= w
				&& fits(dst.len(), dst_stride, w, h)
				&& footprint,
			"filter outside the kernels' contract"
		);
		// The block's G, two rows and two columns into the footprint.
		let g = origin + 2 * src_stride + 2;
		let simd = match kind {
			Filter::Copy => None,
			Filter::H => self.h16,
			Filter::V => self.v16,
			Filter::Hv => self.hv16,
		};
		if let (16, Some(kernel)) = (w, simd) {
			// From the whole slice, not `src[g..]`: the kernels read rows and columns before G.
			// SAFETY: `g` is inside `src`, by the check above, which is also the kernels' memory
			// contract; `Kernels::new` fills the entry only when this CPU runs it.
			unsafe { kernel(dst.as_mut_ptr(), dst_stride, src.as_ptr().add(g), src_stride, h) };
			return;
		}
		let f = match (kind, self.portable) {
			(Filter::Copy, _) => kernels::scalar::copy,
			(Filter::H, false) => kernels::scalar::h,
			(Filter::V, false) => kernels::scalar::v,
			(Filter::Hv, false) => kernels::scalar::hv,
			(Filter::H, true) => kernels::portable::h,
			(Filter::V, true) => kernels::portable::v,
			(Filter::Hv, true) => kernels::portable::hv,
		};
		f(dst, dst_stride, src, g, src_stride, w, h);
	}
}

/// `(h - 1) * stride + w <= len`, without overflowing.
fn fits(len: usize, stride: usize, w: usize, h: usize) -> bool {
	h.checked_sub(1)
		.and_then(|rows| rows.checked_mul(stride))
		.and_then(|start| start.checked_add(w))
		.is_some_and(|end| end <= len)
}

#[cfg(test)]
mod tests;
