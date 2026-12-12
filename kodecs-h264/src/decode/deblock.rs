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

	// bS of every luma edge: [vertical, horizontal][edge][4x4 block along it].
	let mut bs = [[[0u8; 4]; 4]; 2];
	for (dir, edges) in bs.iter_mut().enumerate() {
		for (edge, strengths) in edges.iter_mut().enumerate() {
			// With an 8x8 transform, only luma edges 0 and 2 are filtered (8.7).
			if (edge == 0 && !(if dir == 0 { left } else { top })) || (edge % 2 != 0 && mbs.transform_8x8[addr]) {
				continue;
			}
			for (k, strength_k) in strengths.iter_mut().enumerate() {
				// The q block in the current macroblock, and the p block across the edge.
				let (qx, qy) = if dir == 0 { (edge, k) } else { (k, edge) };
				let q = qx + 4 * qy;
				let (paddr, p) = match (dir, edge) {
					(0, 0) => (addr - 1, 3 + 4 * qy),
					(1, 0) => (addr - mbs.width, qx + 12),
					(0, _) => (addr, q - 1),
					_ => (addr, q - 4),
				};
				*strength_k = strength(motion, mbs, paddr, p, addr, q, edge == 0);
			}
		}
	}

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

/// The boundary strength between 4x4 block `p` of macroblock `paddr` and block `q` of `qaddr`,
/// both raster indices (8.7.2.1), on a macroblock edge when `mb_edge`.
fn strength(motion: &Motion, mbs: &Mbs, paddr: usize, p: usize, qaddr: usize, q: usize, mb_edge: bool) -> u8 {
	if motion.intra[paddr] || motion.intra[qaddr] {
		return if mb_edge { 4 } else { 3 };
	}
	if mbs.coded[paddr] & (1 << p) != 0 || mbs.coded[qaddr] & (1 << q) != 0 {
		return 2;
	}
	let block = |addr: usize, blk: usize| {
		let b8 = part8(blk);
		let refs = [motion.refs[addr][0][b8], motion.refs[addr][1][b8]];
		(refs, motion.mv[addr][0][blk], motion.mv[addr][1][blk])
	};
	u8::from(differs(block(paddr, p), block(qaddr, q)))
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
	let (across, along) = if horizontal { (stride, 1) } else { (1, stride) };
	let origin = (y + PAD) * stride + x + PAD;
	let per = len / 4;
	// Luma reads p3 to q3 and writes p2 to q2; chroma reads p1 to q1 and writes p0 and q0.
	let (reads, writes) = if chroma { (2..6, 3..5) } else { (0..8, 1..7) };
	let data = &mut plane.data;
	for k in 0..len {
		let strength = bs[k / per];
		if strength == 0 {
			continue;
		}
		let q0i = origin + k * along;
		let at = |i: usize| q0i + i * across - 4 * across;
		let mut line = [0u8; 8];
		for i in reads.clone() {
			line[i] = data[at(i)];
		}
		if let Some(out) = filter_line(line, strength, index_a, index_b, chroma) {
			for i in writes.clone() {
				data[at(i)] = out[i];
			}
		}
	}
}

/// Filters one line of samples across an edge, p3 to p0 then q0 to q3 (8.7.2), with
/// `index_a` and `index_b` already clipped to 0..=51, or `None` when filterSamplesFlag leaves
/// it as it is. A chroma line reads only p1 to q1.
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
