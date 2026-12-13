//! The deblocking filter (8.7) for progressive 4:2:0 frames.

use super::mc::{PAD, Plane};
use super::picture::Motion;
use super::state::{Mbs, SliceParams};
use super::tables::{ALPHA, BETA, TC0, chroma_qp};

/// Filters macroblock row `row` of the picture, once every macroblock it and the row below it
/// predict from is reconstructed.
pub fn row(planes: &mut [Plane; 3], motion: &Motion, mbs: &Mbs, slices: &[SliceParams], row: usize) {
	for col in 0..mbs.width {
		macroblock(planes, motion, mbs, slices, row * mbs.width + col);
	}
}

/// Filters one macroblock's left and top edges and its inner edges (8.7.1), luma first.
fn macroblock(planes: &mut [Plane; 3], motion: &Motion, mbs: &Mbs, slices: &[SliceParams], addr: usize) {
	let params = &slices[mbs.slice[addr] as usize];
	if params.disable == 1 {
		return;
	}
	let (col, row) = (addr % mbs.width, addr / mbs.width);
	// With disable_deblocking_filter_idc 2, edges shared with another slice stay unfiltered.
	let left = col > 0 && (params.disable != 2 || mbs.slice[addr - 1] == mbs.slice[addr]);
	let top = row > 0 && (params.disable != 2 || mbs.slice[addr - mbs.width] == mbs.slice[addr]);

	let bs = strengths(motion, mbs, addr, [left, top]);

	let qp = i32::from(mbs.qp[addr]);
	let qp_left = if left { i32::from(mbs.qp[addr - 1]) } else { 0 };
	let qp_top = if top { i32::from(mbs.qp[addr - mbs.width]) } else { 0 };
	let (luma, chroma) = planes.split_at_mut(1);
	let plane = &mut luma[0];
	let (x0, y0) = (16 * col, 16 * row);
	for (dir, edges) in bs.iter().enumerate() {
		for (edge, &strengths) in edges.iter().enumerate() {
			if strengths == [0; 4] {
				continue;
			}
			let neighbour = if dir == 0 { qp_left } else { qp_top };
			let qp_av = if edge == 0 { (qp + neighbour + 1) >> 1 } else { qp };
			let (x, y) = if dir == 0 {
				(x0 + 4 * edge, y0)
			} else {
				(x0, y0 + 4 * edge)
			};
			filter_edge(plane, x, y, dir == 1, 16, strengths, qp_av, params, false);
		}
	}

	for (c, plane) in chroma.iter_mut().enumerate() {
		let offset = params.chroma_qp_offset[c];
		let cqp = |qp: i32| chroma_qp((qp + offset).clamp(0, 51));
		let (x0, y0) = (8 * col, 8 * row);
		for (dir, edges) in bs.iter().enumerate() {
			// Chroma edges 0 and 1 share bS with luma edges 0 and 2.
			for (edge, &strengths) in edges.iter().step_by(2).enumerate() {
				if strengths == [0; 4] {
					continue;
				}
				let neighbour = if dir == 0 { qp_left } else { qp_top };
				let qp_av = if edge == 0 {
					(cqp(qp) + cqp(neighbour) + 1) >> 1
				} else {
					cqp(qp)
				};
				let (x, y) = if dir == 0 {
					(x0 + 4 * edge, y0)
				} else {
					(x0, y0 + 4 * edge)
				};
				filter_edge(plane, x, y, dir == 1, 8, strengths, qp_av, params, true);
			}
		}
	}
}

/// bS of every luma edge of macroblock `addr`, by [vertical, horizontal][edge][4x4 block
/// along it], with the left and top macroblock edges filtered where `outer` says (8.7.2.1).
fn strengths(motion: &Motion, mbs: &Mbs, addr: usize, outer: [bool; 2]) -> [[[u8; 4]; 4]; 2] {
	let mut bs = [[[0u8; 4]; 4]; 2];
	// With an 8x8 transform, only luma edges 0 and 2 are filtered (8.7).
	let step = if mbs.transform_8x8[addr] { 2 } else { 1 };
	let neighbours = [addr.wrapping_sub(1), addr.wrapping_sub(mbs.width)];
	if motion.intra[addr] {
		for (dir, edges) in bs.iter_mut().enumerate() {
			if outer[dir] {
				edges[0] = [4; 4];
			}
			for edge in (step..4).step_by(step) {
				edges[edge] = [3; 4];
			}
		}
		return bs;
	}
	let q = Block::new(motion, mbs, addr);
	// A macroblock predicted whole, as most are, moves alike on every inner edge.
	let uniform =
		q.mv.iter().all(|mv| mv.iter().all(|v| *v == mv[0])) && q.refs.iter().all(|r| r.iter().all(|v| *v == r[0]));
	for (dir, edges) in bs.iter_mut().enumerate() {
		if outer[dir] {
			let paddr = neighbours[dir];
			edges[0] = if motion.intra[paddr] {
				[4; 4]
			} else {
				let p = Block::new(motion, mbs, paddr);
				// The q block on the edge, and the p block across it: the left macroblock's
				// right column, or the top's bottom row.
				core::array::from_fn(|k| {
					let (qb, pb) = if dir == 0 { (4 * k, 4 * k + 3) } else { (k, k + 12) };
					p.strength(pb, &q, qb)
				})
			};
		}
		for edge in (step..4).step_by(step) {
			edges[edge] = core::array::from_fn(|k| {
				let (qb, pb) = if dir == 0 {
					(edge + 4 * k, edge + 4 * k - 1)
				} else {
					(k + 4 * edge, k + 4 * edge - 4)
				};
				if uniform {
					// One motion throughout: only the coefficients set bS.
					2 * u8::from((q.coded >> pb) & 1 != 0 || (q.coded >> qb) & 1 != 0)
				} else {
					q.strength(pb, &q, qb)
				}
			});
		}
	}
	bs
}

/// An inter macroblock's motion and coded blocks, as bS compares them.
struct Block<'a> {
	coded: u16,
	refs: &'a [[u64; 4]; 2],
	mv: &'a [[[i16; 2]; 16]; 2],
}

impl<'a> Block<'a> {
	fn new(motion: &'a Motion, mbs: &Mbs, addr: usize) -> Self {
		Self {
			coded: mbs.coded[addr],
			refs: &motion.refs[addr],
			mv: &motion.mv[addr],
		}
	}

	/// The boundary strength between this macroblock's 4x4 block `p` and `q`'s block `qb`,
	/// both raster indices, neither macroblock intra.
	#[inline(always)]
	fn strength(&self, p: usize, q: &Block<'_>, qb: usize) -> u8 {
		if (self.coded >> p) & 1 != 0 || (q.coded >> qb) & 1 != 0 {
			return 2;
		}
		let motion = |b: &Block<'_>, blk: usize| {
			let b8 = part8(blk);
			([b.refs[0][b8], b.refs[1][b8]], b.mv[0][blk], b.mv[1][blk])
		};
		let (pm, qm) = (motion(self, p), motion(q, qb));
		// Most neighbours move alike, which `differs` would find the long way.
		u8::from(pm != qm && differs(pm, qm))
	}
}

/// Whether two blocks' motion, each the pictures it predicts from by list (0 for none) and
/// its list 0 and list 1 vectors, differs enough for a boundary strength of 1: other pictures,
/// another count of vectors, or vectors for the same picture 4 quarter samples apart (8.7.2.1).
/// The pictures are compared whatever list or index names them.
fn differs((pr, p0, p1): ([u64; 2], [i16; 2], [i16; 2]), (qr, q0, q1): ([u64; 2], [i16; 2], [i16; 2])) -> bool {
	let far = |a: [i16; 2], b: [i16; 2]| {
		(i32::from(a[0]) - i32::from(b[0])).abs() >= 4 || (i32::from(a[1]) - i32::from(b[1])).abs() >= 4
	};
	let count = |r: [u64; 2]| usize::from(r[0] != 0) + usize::from(r[1] != 0);
	if count(pr) != count(qr) {
		return true;
	}
	if count(pr) == 1 {
		let (pref, pmv) = if pr[0] != 0 { (pr[0], p0) } else { (pr[1], p1) };
		let (qref, qmv) = if qr[0] != 0 { (qr[0], q0) } else { (qr[1], q1) };
		return pref != qref || far(pmv, qmv);
	}
	let straight = pr == qr;
	let crossed = pr[0] == qr[1] && pr[1] == qr[0];
	if !straight && !crossed {
		return true;
	}
	if pr[0] != pr[1] {
		// Two pictures: compare the vectors for each.
		return if straight {
			far(p0, q0) || far(p1, q1)
		} else {
			far(p0, q1) || far(p1, q0)
		};
	}
	// Both vectors of each block for one picture: either pairing may match.
	(far(p0, q0) || far(p1, q1)) && (far(p0, q1) || far(p1, q0))
}

/// The 8x8 block holding raster 4x4 block `blk`.
fn part8(blk: usize) -> usize {
	(blk % 4) / 2 + 2 * (blk / 8)
}

/// Filters one edge, `len` samples long, starting at (`x`, `y`): a vertical edge left of that
/// column, or with `horizontal` a horizontal edge above that row (8.7.2).
#[expect(clippy::too_many_arguments, reason = "an edge's geometry and its filter's inputs")]
fn filter_edge(
	plane: &mut Plane,
	x: usize,
	y: usize,
	horizontal: bool,
	len: usize,
	bs: [u8; 4],
	qp_av: i32,
	params: &SliceParams,
	chroma: bool,
) {
	let index_a = (qp_av + params.alpha_offset).clamp(0, 51) as usize;
	let index_b = (qp_av + params.beta_offset).clamp(0, 51) as usize;
	if ALPHA[index_a] == 0 || BETA[index_b] == 0 {
		return;
	}
	let stride = plane.stride;
	let origin = (y + PAD) * stride + x + PAD;
	let edge = Edge::new(bs, index_a, index_b);
	match (len, chroma) {
		(16, false) => edge.filter::<16, false>(&mut plane.data, origin, stride, horizontal),
		(8, true) => edge.filter::<8, true>(&mut plane.data, origin, stride, horizontal),
		_ => unreachable!("a luma edge is 16 samples long and a chroma edge 8"),
	}
}

/// One edge's filter inputs (8.7.2.2), with each bS repeated over its quarter of the lines.
pub(crate) struct Edge {
	bs: [u8; 4],
	alpha: i16,
	beta: i16,
	/// tC0 by bS, 0 where bS is 0 or 4.
	tc0: [i16; 5],
}

impl Edge {
	/// # Panics
	///
	/// When some bS are 4 and others not, which no edge has: 4 is a macroblock edge with an
	/// intra macroblock on either side, so all of it.
	pub(crate) fn new(bs: [u8; 4], index_a: usize, index_b: usize) -> Self {
		assert!(bs == [4; 4] || !bs.contains(&4), "an edge's bS of 4 is all of it");
		let tc0 = |b: usize| i16::from(TC0[index_a][b]);
		Self {
			bs,
			alpha: ALPHA[index_a].into(),
			beta: BETA[index_b].into(),
			tc0: [0, tc0(0), tc0(1), tc0(2), 0],
		}
	}

	/// Filters the `N` lines of the edge whose first q0 sample is `data[origin]`, reading p3 to
	/// q3 (p1 to q1 for `CHROMA`) across it, as [`filter_line`] does each, but every line at once:
	/// the lines are loaded into lanes, transposed for a vertical edge, and filtered without
	/// branches, which the compiler vectorizes.
	#[inline(always)]
	pub(crate) fn filter<const N: usize, const CHROMA: bool>(
		&self,
		data: &mut [u8],
		origin: usize,
		stride: usize,
		horizontal: bool,
	) {
		let mut s = [[0u8; N]; 8];
		if horizontal {
			for (i, s) in s.iter_mut().enumerate() {
				if !CHROMA || (2..6).contains(&i) {
					let at = origin + i * stride - 4 * stride;
					*s = data[at..at + N].try_into().expect("N samples");
				}
			}
		} else {
			let lines: [u64; N] = core::array::from_fn(|k| {
				let at = origin + k * stride - 4;
				u64::from_le_bytes(data[at..at + 8].try_into().expect("8 samples"))
			});
			s = transpose::to_lanes(&lines);
		}
		let mut out = s;
		self.lanes::<N, CHROMA>(&s, &mut out);
		// Chroma writes p0 and q0, and luma p2 to q2; the rest pass through.
		if horizontal {
			for (i, out) in out.iter().enumerate() {
				if (if CHROMA { 3..5 } else { 1..7 }).contains(&i) {
					let at = origin + i * stride - 4 * stride;
					data[at..at + N].copy_from_slice(out);
				}
			}
		} else {
			// p3 and q3 go back as they came.
			for (k, line) in transpose::to_lines(&out).into_iter().enumerate() {
				let at = origin + k * stride - 4;
				data[at..at + 8].copy_from_slice(&line.to_le_bytes());
			}
		}
	}

	/// [`filter_line`] on each lane of `s`, its eight samples p3 to q3 by lane, into `out`: one
	/// loop of selects without branches, which the compiler vectorizes across the lanes.
	#[inline(always)]
	fn lanes<const N: usize, const CHROMA: bool>(&self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		if self.bs[0] == 4 {
			self.strong::<N, CHROMA>(s, out);
		} else {
			self.weak::<N, CHROMA>(s, out);
		}
	}

	/// filterSamplesFlag (8-333) of one line.
	#[inline(always)]
	fn on(&self, p1: i16, p0: i16, q0: i16, q1: i16) -> bool {
		((p0 - q0).abs() < self.alpha) & ((p1 - p0).abs() < self.beta) & ((q1 - q0).abs() < self.beta)
	}

	/// [`lanes`](Self::lanes) where every bS is under 4 (8-334 to 8-345).
	#[inline(always)]
	fn weak<const N: usize, const CHROMA: bool>(&self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		let per = N / 4;
		// tC0 by lane, and -1 where bS is 0, which filters nothing.
		let mut tc0 = [0i16; N];
		for (k, tc0) in tc0.iter_mut().enumerate() {
			let b = self.bs[k / per];
			*tc0 = if b == 0 { -1 } else { self.tc0[usize::from(b)] };
		}
		let beta = self.beta;
		let [_, s2, s1, s0, t0, t1, t2, _] = s;
		let [_, _, o1, o0, u0, u1, _, _] = out;
		for k in 0..N {
			let (p2, p1, p0) = (i16::from(s2[k]), i16::from(s1[k]), i16::from(s0[k]));
			let (q0, q1, q2) = (i16::from(t0[k]), i16::from(t1[k]), i16::from(t2[k]));
			let tc0 = tc0[k];
			let filter = (tc0 >= 0) & self.on(p1, p0, q0, q1);
			let ap = !CHROMA & ((p2 - p0).abs() < beta);
			let aq = !CHROMA & ((q2 - q0).abs() < beta);
			let tc = if CHROMA {
				tc0 + 1
			} else {
				tc0 + i16::from(ap) + i16::from(aq)
			};
			let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).max(-tc).min(tc);
			let avg = (p0 + q0 + 1) >> 1;
			let wp1 = p1 + ((p2 + avg - (p1 << 1)) >> 1).max(-tc0).min(tc0);
			let wq1 = q1 + ((q2 + avg - (q1 << 1)) >> 1).max(-tc0).min(tc0);
			let pick = |set: bool, new: i16, old: i16| (if filter & set { new } else { old }) as u8;
			o0[k] = pick(true, (p0 + delta).clamp(0, 255), p0);
			u0[k] = pick(true, (q0 - delta).clamp(0, 255), q0);
			if !CHROMA {
				o1[k] = pick(ap, wp1, p1);
				u1[k] = pick(aq, wq1, q1);
			}
		}
	}

	/// [`lanes`](Self::lanes) where every bS is 4 (8-346 to 8-360).
	#[inline(always)]
	fn strong<const N: usize, const CHROMA: bool>(&self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		let (alpha, beta) = (self.alpha, self.beta);
		let near_bound = (alpha >> 2) + 2;
		let [s3, s2, s1, s0, t0, t1, t2, t3] = s;
		let [_, o2, o1, o0, u0, u1, u2, _] = out;
		for k in 0..N {
			let (p3, p2, p1, p0) = (i16::from(s3[k]), i16::from(s2[k]), i16::from(s1[k]), i16::from(s0[k]));
			let (q0, q1, q2, q3) = (i16::from(t0[k]), i16::from(t1[k]), i16::from(t2[k]), i16::from(t3[k]));
			let filter = self.on(p1, p0, q0, q1);
			let near = (p0 - q0).abs() < near_bound;
			let sp = !CHROMA & ((p2 - p0).abs() < beta) & near;
			let sq = !CHROMA & ((q2 - q0).abs() < beta) & near;
			let pick = |set: bool, new: i16, old: i16| (if set { new } else { old }) as u8;
			let p0f = if sp {
				(p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3
			} else {
				(2 * p1 + p0 + q1 + 2) >> 2
			};
			let q0f = if sq {
				(p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3
			} else {
				(2 * q1 + q0 + p1 + 2) >> 2
			};
			o0[k] = pick(filter, p0f, p0);
			u0[k] = pick(filter, q0f, q0);
			if !CHROMA {
				o1[k] = pick(filter & sp, (p2 + p1 + p0 + q0 + 2) >> 2, p1);
				o2[k] = pick(filter & sp, (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3, p2);
				u1[k] = pick(filter & sq, (p0 + q0 + q1 + q2 + 2) >> 2, q1);
				u2[k] = pick(filter & sq, (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3, q2);
			}
		}
	}
}

/// Lines of 8 samples, one per lane, to and from the lanes' samples by position across the edge:
/// a byte transpose, in NEON or SSE2 where the target has it (every aarch64 and x86_64 target),
/// which the compiler cannot find on its own.
mod transpose {
	/// `lanes[i][k]` is byte `i` of `lines[k]`, its bytes little-endian.
	#[inline(always)]
	pub fn to_lanes<const N: usize>(lines: &[u64; N]) -> [[u8; N]; 8] {
		#[cfg(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		))]
		{
			if let Ok(lines) = <&[u64; 16]>::try_from(lines.as_slice()) {
				// SAFETY: the target has the feature, by the `cfg` above.
				let cols = unsafe { simd::sixteen(lines) };
				return core::array::from_fn(|i| cols[i].as_slice().try_into().expect("N lanes"));
			}
			if let Ok(lines) = <&[u64; 8]>::try_from(lines.as_slice()) {
				// SAFETY: as above.
				let cols = unsafe { simd::eight(lines) };
				return core::array::from_fn(|i| cols[i].to_le_bytes().as_slice().try_into().expect("N lanes"));
			}
		}
		core::array::from_fn(|i| core::array::from_fn(|k| lines[k].to_le_bytes()[i]))
	}

	/// The inverse of [`to_lanes`].
	#[inline(always)]
	pub fn to_lines<const N: usize>(lanes: &[[u8; N]; 8]) -> [u64; N] {
		#[cfg(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		))]
		{
			if N == 16 {
				let cols: [[u8; 16]; 8] = core::array::from_fn(|i| lanes[i].as_slice().try_into().expect("16 lanes"));
				// SAFETY: as above.
				let lines = unsafe { simd::sixteen_back(&cols) };
				return lines.as_slice().try_into().expect("N lines");
			}
			if N == 8 {
				let cols: [u64; 8] =
					core::array::from_fn(|i| u64::from_le_bytes(lanes[i].as_slice().try_into().expect("8 lanes")));
				// SAFETY: as above.
				return unsafe { simd::eight(&cols) }.as_slice().try_into().expect("N lines");
			}
		}
		core::array::from_fn(|k| u64::from_le_bytes(core::array::from_fn(|i| lanes[i][k])))
	}

	#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
	mod simd {
		use core::arch::aarch64::*;

		/// Transposes eight rows of 8 bytes, in each 64-bit half of `r` independently.
		#[inline]
		#[target_feature(enable = "neon")]
		fn transpose(r: [uint8x16_t; 8]) -> [uint8x16_t; 8] {
			let b = [
				vtrnq_u8(r[0], r[1]),
				vtrnq_u8(r[2], r[3]),
				vtrnq_u8(r[4], r[5]),
				vtrnq_u8(r[6], r[7]),
			];
			let h = |v: uint8x16_t| vreinterpretq_u16_u8(v);
			let w = [
				vtrnq_u16(h(b[0].0), h(b[1].0)),
				vtrnq_u16(h(b[0].1), h(b[1].1)),
				vtrnq_u16(h(b[2].0), h(b[3].0)),
				vtrnq_u16(h(b[2].1), h(b[3].1)),
			];
			let d = |v: uint16x8_t| vreinterpretq_u32_u16(v);
			let c = [
				vtrnq_u32(d(w[0].0), d(w[2].0)),
				vtrnq_u32(d(w[1].0), d(w[3].0)),
				vtrnq_u32(d(w[0].1), d(w[2].1)),
				vtrnq_u32(d(w[1].1), d(w[3].1)),
			];
			let u = |v: uint32x4_t| vreinterpretq_u8_u32(v);
			[
				u(c[0].0),
				u(c[1].0),
				u(c[2].0),
				u(c[3].0),
				u(c[0].1),
				u(c[1].1),
				u(c[2].1),
				u(c[3].1),
			]
		}

		#[inline]
		#[target_feature(enable = "neon")]
		fn halves(v: uint8x16_t) -> [u64; 2] {
			let v = vreinterpretq_u64_u8(v);
			[vgetq_lane_u64::<0>(v), vgetq_lane_u64::<1>(v)]
		}

		#[inline]
		#[target_feature(enable = "neon")]
		fn join(lo: u64, hi: u64) -> uint8x16_t {
			vcombine_u8(vcreate_u8(lo), vcreate_u8(hi))
		}

		/// Sixteen lines to eight columns of 16.
		#[inline]
		#[target_feature(enable = "neon")]
		pub fn sixteen(lines: &[u64; 16]) -> [[u8; 16]; 8] {
			let cols = transpose(core::array::from_fn(|k| join(lines[k], lines[k + 8])));
			cols.map(|c| {
				let [lo, hi] = halves(c);
				let mut out = [0u8; 16];
				out[..8].copy_from_slice(&lo.to_le_bytes());
				out[8..].copy_from_slice(&hi.to_le_bytes());
				out
			})
		}

		/// Eight columns of 16 back to sixteen lines.
		#[inline]
		#[target_feature(enable = "neon")]
		pub fn sixteen_back(cols: &[[u8; 16]; 8]) -> [u64; 16] {
			let half = |c: &[u8; 16], h: usize| u64::from_le_bytes(c[8 * h..8 * h + 8].try_into().expect("8 bytes"));
			let rows = transpose(core::array::from_fn(|i| join(half(&cols[i], 0), half(&cols[i], 1))));
			let rows = rows.map(|r| halves(r));
			core::array::from_fn(|k| rows[k % 8][k / 8])
		}

		/// Eight lines of 8 to eight columns of 8, or back.
		#[inline]
		#[target_feature(enable = "neon")]
		pub fn eight(lines: &[u64; 8]) -> [u64; 8] {
			transpose(core::array::from_fn(|k| join(lines[k], 0))).map(|c| halves(c)[0])
		}
	}

	#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
	mod simd {
		use core::arch::x86_64::*;

		/// Transposes eight rows of 8 bytes, held in the low halves of `r`, into eight columns in
		/// the low halves of the result; `hi` takes the rows from the high halves instead.
		#[inline]
		#[target_feature(enable = "sse2")]
		fn transpose(r: [__m128i; 8], hi: bool) -> [__m128i; 8] {
			let bytes = |a, b| {
				if hi {
					_mm_unpackhi_epi8(a, b)
				} else {
					_mm_unpacklo_epi8(a, b)
				}
			};
			// Each row's byte pairs interleaved with the next row's.
			let b = [
				bytes(r[0], r[1]),
				bytes(r[2], r[3]),
				bytes(r[4], r[5]),
				bytes(r[6], r[7]),
			];
			let w = [
				_mm_unpacklo_epi16(b[0], b[1]),
				_mm_unpackhi_epi16(b[0], b[1]),
				_mm_unpacklo_epi16(b[2], b[3]),
				_mm_unpackhi_epi16(b[2], b[3]),
			];
			// Two columns of eight in each.
			let d = [
				_mm_unpacklo_epi32(w[0], w[2]),
				_mm_unpackhi_epi32(w[0], w[2]),
				_mm_unpacklo_epi32(w[1], w[3]),
				_mm_unpackhi_epi32(w[1], w[3]),
			];
			let zero = _mm_setzero_si128();
			[
				d[0],
				_mm_unpackhi_epi64(d[0], zero),
				d[1],
				_mm_unpackhi_epi64(d[1], zero),
				d[2],
				_mm_unpackhi_epi64(d[2], zero),
				d[3],
				_mm_unpackhi_epi64(d[3], zero),
			]
		}

		#[inline]
		#[target_feature(enable = "sse2")]
		fn low(v: __m128i) -> u64 {
			_mm_cvtsi128_si64(v) as u64
		}

		#[inline]
		#[target_feature(enable = "sse2")]
		fn join(lo: u64, hi: u64) -> __m128i {
			_mm_set_epi64x(hi as i64, lo as i64)
		}

		/// Sixteen lines to eight columns of 16.
		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn sixteen(lines: &[u64; 16]) -> [[u8; 16]; 8] {
			let top = transpose(core::array::from_fn(|k| join(lines[k], 0)), false);
			let bottom = transpose(core::array::from_fn(|k| join(lines[k + 8], 0)), false);
			core::array::from_fn(|i| {
				let mut out = [0u8; 16];
				out[..8].copy_from_slice(&low(top[i]).to_le_bytes());
				out[8..].copy_from_slice(&low(bottom[i]).to_le_bytes());
				out
			})
		}

		/// Eight columns of 16 back to sixteen lines.
		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn sixteen_back(cols: &[[u8; 16]; 8]) -> [u64; 16] {
			let half = |c: &[u8; 16], h: usize| u64::from_le_bytes(c[8 * h..8 * h + 8].try_into().expect("8 bytes"));
			let regs: [__m128i; 8] = core::array::from_fn(|i| join(half(&cols[i], 0), half(&cols[i], 1)));
			let top = transpose(regs, false);
			let bottom = transpose(regs, true);
			core::array::from_fn(|k| if k < 8 { low(top[k]) } else { low(bottom[k - 8]) })
		}

		/// Eight lines of 8 to eight columns of 8, or back.
		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn eight(lines: &[u64; 8]) -> [u64; 8] {
			transpose(core::array::from_fn(|k| join(lines[k], 0)), false).map(|v| low(v))
		}
	}
}

/// Filters one line of samples across an edge, p3 to p0 then q0 to q3 (8.7.2), with
/// `index_a` and `index_b` already clipped to 0..=51, or `None` when filterSamplesFlag leaves
/// it as it is. A chroma line reads only p1 to q1.
#[cfg_attr(not(test), expect(dead_code, reason = "the reference the lanes are tested against"))]
pub fn filter_line(line: [u8; 8], bs: u8, index_a: usize, index_b: usize, chroma: bool) -> Option<[u8; 8]> {
	let s = line.map(i32::from);
	let [p3, p2, p1, p0, q0, q1, q2, q3] = s;
	let alpha = i32::from(ALPHA[index_a]);
	let beta = i32::from(BETA[index_b]);
	if bs == 0 || (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
		return None;
	}
	let ap = (p2 - p0).abs();
	let aq = (q2 - q0).abs();
	let mut out = s;
	if bs < 4 {
		let tc0 = i32::from(TC0[index_a][bs as usize - 1]);
		let tc = if chroma {
			tc0 + 1
		} else {
			tc0 + i32::from(ap < beta) + i32::from(aq < beta)
		};
		let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
		out[3] = (p0 + delta).clamp(0, 255);
		out[4] = (q0 - delta).clamp(0, 255);
		if !chroma && ap < beta {
			out[2] = p1 + ((p2 + ((p0 + q0 + 1) >> 1) - (p1 << 1)) >> 1).clamp(-tc0, tc0);
		}
		if !chroma && aq < beta {
			out[5] = q1 + ((q2 + ((p0 + q0 + 1) >> 1) - (q1 << 1)) >> 1).clamp(-tc0, tc0);
		}
	} else {
		let strong = (p0 - q0).abs() < (alpha >> 2) + 2;
		if !chroma && ap < beta && strong {
			out[3] = (p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3;
			out[2] = (p2 + p1 + p0 + q0 + 2) >> 2;
			out[1] = (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3;
		} else {
			out[3] = (2 * p1 + p0 + q1 + 2) >> 2;
		}
		if !chroma && aq < beta && strong {
			out[4] = (p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3;
			out[5] = (p0 + q0 + q1 + q2 + 2) >> 2;
			out[6] = (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3;
		} else {
			out[4] = (2 * q1 + q0 + p1 + 2) >> 2;
		}
	}
	Some(out.map(|v| v as u8))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::encode::tests::Rng;

	/// Each edge filtered whole, its lines in lanes, matches [`filter_line`] on each
	/// line alone: luma and chroma, across and along rows, at every bS,
	/// indexA, and indexB, over samples close enough that most lines filter.
	#[test]
	fn edges_match_lines() {
		let mut rng = Rng::new(1);
		for _ in 0..20_000 {
			let chroma = rng.below(2) == 1;
			let horizontal = rng.below(2) == 1;
			let len = if chroma { 8 } else { 16 };
			let mut plane = Plane::new(32, 32);
			let base = rng.below(256) as i32;
			let spread = [3, 9, 33, 256][rng.below(4) as usize];
			for v in &mut plane.data {
				*v = (base + rng.below(spread) as i32 - spread as i32 / 2).clamp(0, 255) as u8;
			}
			// An edge's bS is 4 throughout or nowhere.
			let bs: [u8; 4] = if rng.below(4) == 0 {
				[4; 4]
			} else {
				core::array::from_fn(|_| rng.below(4) as u8)
			};
			let index_a = rng.below(52) as usize;
			let index_b = rng.below(52) as usize;

			let mut want = plane.clone();
			let stride = plane.stride;
			let origin = (8 + PAD) * stride + 8 + PAD;
			let (across, along) = if horizontal { (stride, 1) } else { (1, stride) };
			for k in 0..len {
				let at = |i: usize| origin + k * along + i * across - 4 * across;
				let line = core::array::from_fn(|i| want.data[at(i)]);
				if let Some(out) = filter_line(line, bs[k / (len / 4)], index_a, index_b, chroma) {
					for i in if chroma { 3..5 } else { 1..7 } {
						want.data[at(i)] = out[i];
					}
				}
			}

			let edge = Edge::new(bs, index_a, index_b);
			if chroma {
				edge.filter::<8, true>(&mut plane.data, origin, stride, horizontal);
			} else {
				edge.filter::<16, false>(&mut plane.data, origin, stride, horizontal);
			}
			assert!(
				plane.data == want.data,
				"bS {bs:?}, indexA {index_a}, indexB {index_b}, chroma {chroma}, horizontal {horizontal}"
			);
		}
	}

	/// The SIMD transposes match the plain one, both ways.
	#[test]
	fn transposes() {
		let mut rng = Rng::new(2);
		for _ in 0..100 {
			let lines: [u64; 16] = core::array::from_fn(|_| rng.next());
			let lanes = transpose::to_lanes(&lines);
			for (i, lane) in lanes.iter().enumerate() {
				for (k, line) in lines.iter().enumerate() {
					assert_eq!(lane[k], line.to_le_bytes()[i]);
				}
			}
			assert_eq!(transpose::to_lines(&lanes), lines);
			let lines: [u64; 8] = core::array::from_fn(|_| rng.next());
			let lanes = transpose::to_lanes(&lines);
			for (i, lane) in lanes.iter().enumerate() {
				for (k, line) in lines.iter().enumerate() {
					assert_eq!(lane[k], line.to_le_bytes()[i]);
				}
			}
			assert_eq!(transpose::to_lines(&lanes), lines);
		}
	}
}
