//! Inter prediction: motion vectors from their predictors and differences (8.4.1), direct
//! prediction (8.4.1.2), and the weighted samples of one or two references (8.4.2).

use super::{Around, Motion, Shape, Slice, Weighting, blk_index, part8};
use crate::decode::macroblock::{Kind, Mb, sub_partitions};
use crate::decode::mc::{self, PAD, Plane};
use crate::decode::refs::Ref;
use crate::syntax::Error;

/// Spatial direct prediction's per-macroblock outcome (8.4.1.2.2): each list's reference index,
/// -1 where unused, and predicted motion vector, and `directZeroPredictionFlag`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Spatial {
	ref_idx: [i8; 2],
	mv: [[i32; 2]; 2],
	zero: bool,
}

/// One component's weights (8.4.2.3): `logWD`, and `w` and `o` by list.
#[derive(Debug, Clone, Copy)]
struct Weights {
	log_wd: u32,
	w: [i32; 2],
	o: [i32; 2],
}

impl Weights {
	/// Whether list `l` alone weights each sample to itself: 8-218 and 8-219 with `w` of
	/// `2^logWD` and no offset, as a reference without explicit weights gets.
	fn identity(&self, l: usize) -> bool {
		self.w[l] == 1 << self.log_wd && self.o[l] == 0
	}

	/// Whether both lists' weights reduce 8-220 to the default average, 8-221.
	fn average(&self) -> bool {
		self.identity(0) && self.identity(1)
	}
}

/// `MinPositive` (8-140).
fn min_positive(x: i32, y: i32) -> i32 {
	if x >= 0 && y >= 0 { x.min(y) } else { x.max(y) }
}

/// `DistScaleFactor` (8-150, 8-151) of the current picture at `cur` between references at
/// `poc0` and `poc1`, which differ.
fn dist_scale(cur: i32, poc0: i32, poc1: i32) -> i32 {
	let tb = (i64::from(cur) - i64::from(poc0)).clamp(-128, 127) as i32;
	let td = (i64::from(poc1) - i64::from(poc0)).clamp(-128, 127) as i32;
	let tx = (16384 + (td / 2).abs()) / td;
	((tb * tx + 32) >> 6).clamp(-1024, 1023)
}

impl<'a> Slice<'a> {
	/// An inter macroblock: each partition's motion vectors and prediction, then the luma
	/// residual (8.4), leaving its motion in `motion`.
	pub(super) fn inter(&mut self, around: &Around, mb: &Mb, motion: &mut Motion) -> Result<(), Error> {
		let addr = around.addr;
		let mut spatial = None;
		let refs = |i: usize| [mb.ref_idx[0][i], mb.ref_idx[1][i]];
		let mvd = |i: usize, s: usize| [mb.mvd[0][i][s], mb.mvd[1][i][s]];
		match mb.kind {
			Kind::Direct => {
				for b8 in 0..4 {
					self.direct(around, motion, b8, &mut spatial)?;
				}
				self.predict_direct(addr, motion, [true; 4])?;
			}
			Kind::Inter16x16 => {
				self.partition(
					around,
					motion,
					(0, 0, 4, 4),
					mb.pred[0],
					refs(0),
					mvd(0, 0),
					Shape::Other,
				)?;
			}
			Kind::Inter16x8 => {
				for i in 0..2 {
					let geometry = (0, 2 * i, 4, 2);
					self.partition(around, motion, geometry, mb.pred[i], refs(i), mvd(i, 0), Shape::Wide(i))?;
				}
			}
			Kind::Inter8x16 => {
				for i in 0..2 {
					let geometry = (2 * i, 0, 2, 4);
					self.partition(around, motion, geometry, mb.pred[i], refs(i), mvd(i, 0), Shape::Tall(i))?;
				}
			}
			_ => {
				for i in 0..4 {
					if mb.pred[i] == 0 {
						self.direct(around, motion, i, &mut spatial)?;
						let mut blocks = [false; 4];
						blocks[i] = true;
						self.predict_direct(addr, motion, blocks)?;
						continue;
					}
					let (bx, by) = (2 * (i % 2), 2 * (i / 2));
					for s in 0..sub_partitions(mb.sub[i]) {
						let (sx, sy, w, h) = match mb.sub[i] {
							0 => (0, 0, 2, 2),
							1 => (0, s, 2, 1),
							2 => (s, 0, 1, 2),
							_ => (s % 2, s / 2, 1, 1),
						};
						let geometry = (bx + sx, by + sy, w, h);
						self.partition(around, motion, geometry, mb.pred[i], refs(i), mvd(i, s), Shape::Other)?;
					}
				}
			}
		}
		self.inter_residual(addr, mb)
	}

	/// One partition of `(x, y, w, h)` 4x4 blocks predicting from the lists in `pred` with
	/// reference indices `refs` and vector differences `mvd`: its motion vectors (8.4.1),
	/// recorded in `motion`, and its prediction.
	#[expect(clippy::too_many_arguments, reason = "a partition's geometry and syntax")]
	fn partition(
		&mut self,
		around: &Around,
		motion: &mut Motion,
		(x, y, w, h): (usize, usize, usize, usize),
		pred: u8,
		refs: [u8; 2],
		mvd: [[i32; 2]; 2],
		shape: Shape,
	) -> Result<(), Error> {
		let mut ref_idx = [-1i8; 2];
		let mut mv = [[0i32; 2]; 2];
		for l in 0..2 {
			if pred & (1 << l) == 0 {
				continue;
			}
			let r = refs[l] as i8;
			let mvp = self.mvp(around, motion, l, x, y, w, r.into(), shape);
			let v = [mvp[0] + mvd[l][0], mvp[1] + mvd[l][1]];
			self.check_mv(v)?;
			ref_idx[l] = r;
			mv[l] = v;
			for by in y..y + h {
				for bx in x..x + w {
					motion.mv[l][bx + 4 * by] = v;
				}
			}
			for by in (y..y + h).step_by(2) {
				for bx in (x..x + w).step_by(2) {
					motion.ref_idx[l][part8(bx, by)] = r;
				}
			}
		}
		self.predict(around.addr, x, y, w, h, ref_idx, mv)
	}

	/// The list `l` motion of the 4x4 block at (`x`, `y`) relative to the current macroblock,
	/// which may lie in a neighbour (6.4.11.7): `None` when unavailable, a reference index of -1
	/// with a zero vector when intra or not predicting from the list. `start` is the current
	/// partition's first `luma4x4BlkIdx`, before which the current macroblock's blocks are
	/// decoded.
	pub(super) fn motion_at(
		&self,
		around: &Around,
		motion: &Motion,
		l: usize,
		x: isize,
		y: isize,
		start: usize,
	) -> Option<(i32, [i32; 2])> {
		let (n, bx, by) = match (x < 0, y < 0, x >= 4) {
			(true, true, _) => (around.d?, 3, 3),
			(true, false, _) => (around.a?, 3, y as usize),
			(false, true, false) => (around.b?, x as usize, 3),
			(false, true, true) => (around.c?, 0, 3),
			(false, false, true) => return None,
			(false, false, false) => {
				let (x, y) = (x as usize, y as usize);
				if blk_index(x, y) >= start {
					return None;
				}
				return Some((motion.ref_idx[l][part8(x, y)].into(), motion.mv[l][x + 4 * y]));
			}
		};
		let pic = &self.pic.motion;
		if pic.intra[n] {
			return Some((-1, [0, 0]));
		}
		let mv = pic.mv[n][l][bx + 4 * by];
		Some((pic.ref_idx[n][l][part8(bx, by)].into(), [mv[0].into(), mv[1].into()]))
	}

	/// The list `l` motion vector predictor of the partition `w` 4x4 blocks wide at (`x`, `y`)
	/// with reference index `r` (8.4.1.3).
	#[expect(clippy::too_many_arguments, reason = "a partition's list, geometry, and reference")]
	pub(super) fn mvp(
		&self,
		around: &Around,
		motion: &Motion,
		l: usize,
		x: usize,
		y: usize,
		w: usize,
		r: i32,
		shape: Shape,
	) -> [i32; 2] {
		let start = blk_index(x, y);
		let (xi, yi) = (x as isize, y as isize);
		let a = self.motion_at(around, motion, l, xi - 1, yi, start);
		let b = self.motion_at(around, motion, l, xi, yi - 1, start);
		let c = self
			.motion_at(around, motion, l, xi + w as isize, yi - 1, start)
			.or_else(|| self.motion_at(around, motion, l, xi - 1, yi - 1, start));
		let unavailable = (-1, [0, 0]);
		let (ra, rb, rc) = (
			a.unwrap_or(unavailable),
			b.unwrap_or(unavailable),
			c.unwrap_or(unavailable),
		);
		let directional = match shape {
			Shape::Wide(0) => Some(rb),
			Shape::Wide(_) | Shape::Tall(0) => Some(ra),
			Shape::Tall(_) => Some(rc),
			Shape::Other => None,
		};
		if let Some((nr, mv)) = directional
			&& nr == r
		{
			return mv;
		}
		// With neither B nor C available, A stands in for both (8.4.1.3.1).
		let (rb, rc) = if b.is_none() && c.is_none() && a.is_some() {
			(ra, ra)
		} else {
			(rb, rc)
		};
		let matches = [ra, rb, rc].iter().filter(|n| n.0 == r).count();
		if matches == 1 {
			return [ra, rb, rc].into_iter().find(|n| n.0 == r).map_or([0, 0], |n| n.1);
		}
		let median = |i: usize| {
			let (p, q, s) = (ra.1[i], rb.1[i], rc.1[i]);
			p.max(q).min(p.min(q).max(s))
		};
		[median(0), median(1)]
	}

	/// Spatial direct prediction's reference indices and predictors, the same for every block
	/// of the macroblock (8.4.1.2.2).
	fn spatial(&self, around: &Around) -> Spatial {
		let empty = Motion::new();
		let mut ref_idx = [-1i8; 2];
		for (l, out) in ref_idx.iter_mut().enumerate() {
			let at = |x, y| self.motion_at(around, &empty, l, x, y, 0).map_or(-1, |n| n.0);
			let c = self
				.motion_at(around, &empty, l, 4, -1, 0)
				.or_else(|| self.motion_at(around, &empty, l, -1, -1, 0))
				.map_or(-1, |n| n.0);
			*out = min_positive(at(-1, 0), min_positive(at(0, -1), c)) as i8;
		}
		let zero = ref_idx == [-1, -1];
		let mut mv = [[0; 2]; 2];
		if zero {
			ref_idx = [0, 0];
		} else {
			for l in 0..2 {
				if ref_idx[l] >= 0 {
					mv[l] = self.mvp(around, &empty, l, 0, 0, 4, ref_idx[l].into(), Shape::Other);
				}
			}
		}
		Spatial { ref_idx, mv, zero }
	}

	/// The motion of 8x8 block `b8` of a direct macroblock or sub-macroblock (8.4.1.2), into
	/// `motion`; `spatial` caches spatial direct prediction's per-macroblock part.
	pub(super) fn direct(
		&self,
		around: &Around,
		motion: &mut Motion,
		b8: usize,
		spatial: &mut Option<Spatial>,
	) -> Result<(), Error> {
		let refs = self.refs;
		let col = refs[1].first().and_then(Option::as_ref).ok_or(Error::Reference)?;
		let cm = &col.pic.motion;
		let addr = around.addr;
		let intra = *cm.intra.get(addr).ok_or(Error::Reference)?;
		if self.direct_spatial && spatial.is_none() {
			*spatial = Some(self.spatial(around));
		}
		let (bx, by) = (2 * (b8 % 2), 2 * (b8 / 2));
		for (x, y) in [(bx, by), (bx + 1, by), (bx, by + 1), (bx + 1, by + 1)] {
			// The co-located block: the corner of the 8x8 block under direct_8x8_inference_flag
			// (8.4.1.2.1).
			let (cx, cy) = if self.direct_8x8 {
				(3 * (b8 % 2), 3 * (b8 / 2))
			} else {
				(x, y)
			};
			let (c8, cb) = (part8(cx, cy), cx + 4 * cy);
			let (mv_col, ref_col, pic_col) = if intra {
				([0, 0], -1, 0)
			} else {
				let l = if cm.ref_idx[addr][0][c8] >= 0 { 0 } else { 1 };
				let mv = cm.mv[addr][l][cb];
				(
					[i32::from(mv[0]), i32::from(mv[1])],
					cm.ref_idx[addr][l][c8],
					cm.refs[addr][l][c8],
				)
			};
			let (ref_idx, mv) = match spatial {
				Some(s) => {
					let col_zero = !col.long_term && ref_col == 0 && mv_col[0].abs() <= 1 && mv_col[1].abs() <= 1;
					let mut mv = [[0; 2]; 2];
					for (l, mv) in mv.iter_mut().enumerate() {
						if s.ref_idx[l] >= 0 && !s.zero && !(s.ref_idx[l] == 0 && col_zero) {
							*mv = s.mv[l];
						}
					}
					(s.ref_idx, mv)
				}
				None => {
					// The lowest index of list 0 naming the picture the co-located block
					// predicted from (8.4.1.2.3).
					let r0 = if ref_col < 0 {
						0
					} else {
						refs[0]
							.iter()
							.position(|r| r.as_ref().is_some_and(|r| r.id == pic_col))
							.ok_or(Error::Reference)?
					};
					let pic0 = refs[0].get(r0).and_then(Option::as_ref).ok_or(Error::Reference)?;
					let mv = if pic0.long_term || col.poc == pic0.poc {
						[mv_col, [0, 0]]
					} else {
						let scale = dist_scale(self.poc, pic0.poc, col.poc);
						let mv0 = mv_col.map(|v| (scale * v + 128) >> 8);
						[mv0, [mv0[0] - mv_col[0], mv0[1] - mv_col[1]]]
					};
					self.check_mv(mv[0])?;
					self.check_mv(mv[1])?;
					([r0 as i8, 0], mv)
				}
			};
			for l in 0..2 {
				motion.ref_idx[l][b8] = ref_idx[l];
				motion.mv[l][x + 4 * y] = if ref_idx[l] >= 0 { mv[l] } else { [0, 0] };
			}
		}
		Ok(())
	}

	/// Predicts the direct 8x8 blocks of `blocks` from their motion: whole, under
	/// `direct_8x8_inference_flag`, where every 4x4 block shares it, or block by block.
	pub(super) fn predict_direct(&mut self, addr: usize, motion: &Motion, blocks: [bool; 4]) -> Result<(), Error> {
		// One motion throughout, as spatial direct prediction mostly gives, predicts as one
		// block: interpolation works sample by sample, whatever the block's size.
		if blocks == [true; 4]
			&& motion.ref_idx.iter().all(|r| r.iter().all(|&i| i == r[0]))
			&& motion.mv.iter().all(|mv| mv.iter().all(|&v| v == mv[0]))
		{
			let ref_idx = [motion.ref_idx[0][0], motion.ref_idx[1][0]];
			return self.predict(addr, 0, 0, 4, 4, ref_idx, [motion.mv[0][0], motion.mv[1][0]]);
		}
		for b8 in (0..4).filter(|&b8| blocks[b8]) {
			let (bx, by) = (2 * (b8 % 2), 2 * (b8 / 2));
			let ref_idx = [motion.ref_idx[0][b8], motion.ref_idx[1][b8]];
			if self.direct_8x8 {
				let at = bx + 4 * by;
				self.predict(addr, bx, by, 2, 2, ref_idx, [motion.mv[0][at], motion.mv[1][at]])?;
			} else {
				for (x, y) in [(bx, by), (bx + 1, by), (bx, by + 1), (bx + 1, by + 1)] {
					let at = x + 4 * y;
					self.predict(addr, x, y, 1, 1, ref_idx, [motion.mv[0][at], motion.mv[1][at]])?;
				}
			}
		}
		Ok(())
	}

	/// The reference list `l`'s entry `r`, which must hold a picture.
	fn reference(&self, l: usize, r: i8) -> Result<&'a Ref, Error> {
		let list: &'a [Option<Ref>] = self.refs[l];
		list.get(r as usize).and_then(Option::as_ref).ok_or(Error::Reference)
	}

	/// The weights of a block predicting from list entries `ref_idx` (8.4.2.3) for luma, Cb,
	/// and Cr, or `None` for the default: an average, or a copy.
	fn weights(&self, ref_idx: [i8; 2], refs: [Option<&Ref>; 2]) -> Result<Option<[Weights; 3]>, Error> {
		match self.weighting {
			Weighting::Default => Ok(None),
			Weighting::Implicit => {
				let [Some(pic0), Some(pic1)] = refs else {
					return Ok(None);
				};
				let (mut w0, mut w1) = (32, 32);
				if pic0.poc != pic1.poc && !pic0.long_term && !pic1.long_term {
					let scale = dist_scale(self.poc, pic0.poc, pic1.poc) >> 2;
					if (-64..=128).contains(&scale) {
						(w0, w1) = (64 - scale, scale);
					}
				}
				let w = Weights {
					log_wd: 5,
					w: [w0, w1],
					o: [0, 0],
				};
				Ok(Some([w; 3]))
			}
			Weighting::Explicit(table) => {
				let entry = |l: usize| {
					let list = if l == 0 { &table.l0 } else { &table.l1 };
					match ref_idx[l] {
						r if r < 0 => Ok(None),
						r => list.get(r as usize).map(Some).ok_or(Error::Range),
					}
				};
				let (e0, e1) = (entry(0)?, entry(1)?);
				let luma = Weights {
					log_wd: table.luma_log2_denom.into(),
					w: [e0.map_or(0, |e| e.luma_weight), e1.map_or(0, |e| e.luma_weight)],
					o: [e0.map_or(0, |e| e.luma_offset), e1.map_or(0, |e| e.luma_offset)],
				};
				let chroma = |c: usize| Weights {
					log_wd: table.chroma_log2_denom.into(),
					w: [
						e0.map_or(0, |e| e.chroma_weight[c]),
						e1.map_or(0, |e| e.chroma_weight[c]),
					],
					o: [
						e0.map_or(0, |e| e.chroma_offset[c]),
						e1.map_or(0, |e| e.chroma_offset[c]),
					],
				};
				let weights = [luma, chroma(0), chroma(1)];
				// Bi-predictive weights sum within -128..=128, or 127 at the finest denominator
				// (8-298).
				if e0.is_some() && e1.is_some() {
					for w in &weights {
						let sum = w.w[0] + w.w[1];
						if sum < -128 || sum > if w.log_wd == 7 { 127 } else { 128 } {
							return Err(Error::Range);
						}
					}
				}
				Ok(Some(weights))
			}
		}
	}

	/// Predicts the partition of `w` by `h` 4x4 blocks at (`x`, `y`) of macroblock `addr` from
	/// list entries `ref_idx` (-1 where a list is unused) with motion vectors `mv`, luma and
	/// chroma (8.4.2).
	#[expect(clippy::too_many_arguments, reason = "a partition's geometry and motion")]
	pub(super) fn predict(
		&mut self,
		addr: usize,
		x: usize,
		y: usize,
		w: usize,
		h: usize,
		ref_idx: [i8; 2],
		mv: [[i32; 2]; 2],
	) -> Result<(), Error> {
		let refs = [
			(ref_idx[0] >= 0).then(|| self.reference(0, ref_idx[0])).transpose()?,
			(ref_idx[1] >= 0).then(|| self.reference(1, ref_idx[1])).transpose()?,
		];
		let weights = self.weights(ref_idx, refs)?;
		let (x0, y0) = self.origin(addr);
		let (lx, ly) = (x0 + 4 * x, y0 + 4 * y);
		let (pw, ph) = (4 * w, 4 * h);
		match refs {
			[Some(r), None] | [None, Some(r)] => {
				let l = usize::from(refs[0].is_none());
				// One list predicts straight into the picture, then weights there.
				for c in 0..3 {
					let plane = &mut self.pic.planes[c];
					let stride = plane.stride;
					let (bx, by, bw, bh) = if c == 0 {
						(lx, ly, pw, ph)
					} else {
						(lx / 2, ly / 2, pw / 2, ph / 2)
					};
					let at = (by + PAD) * stride + bx + PAD;
					block(
						self.kernels,
						&mut plane.data[at..],
						stride,
						&r.pic.planes[c],
						c,
						bx,
						by,
						bw,
						bh,
						mv[l],
					);
					if let Some(wt) = weights.map(|w| w[c]).filter(|wt| !wt.identity(l)) {
						by_width(bw, |w| weight1(w, &mut plane.data[at..], stride, bh, wt, l));
					}
				}
			}
			[Some(r0), Some(r1)] => {
				let mut p0 = [0u8; 256];
				let mut p1 = [0u8; 256];
				for c in 0..3 {
					let (bx, by, bw, bh) = if c == 0 {
						(lx, ly, pw, ph)
					} else {
						(lx / 2, ly / 2, pw / 2, ph / 2)
					};
					block(self.kernels, &mut p0, 16, &r0.pic.planes[c], c, bx, by, bw, bh, mv[0]);
					block(self.kernels, &mut p1, 16, &r1.pic.planes[c], c, bx, by, bw, bh, mv[1]);
					let plane = &mut self.pic.planes[c];
					let stride = plane.stride;
					let at = (by + PAD) * stride + bx + PAD;
					match weights.map(|w| w[c]).filter(|wt| !wt.average()) {
						None => mc::kernels::portable::average(&mut plane.data[at..], stride, &p0, &p1, bw, bh),
						Some(wt) => by_width(bw, |w| weight2(w, &mut plane.data[at..], stride, &p0, &p1, bh, wt)),
					}
				}
			}
			[None, None] => return Err(Error::Reference),
		}
		Ok(())
	}
}

/// Predicts component `c`'s `w` by `h` block at (`x`, `y`) from `src` displaced by the luma
/// vector `mv` into `dst`, rows `stride` apart: luma by quarter-sample interpolation, chroma by
/// eighth-sample (8.4.2.2).
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
fn block(
	kernels: &mc::Kernels,
	dst: &mut [u8],
	stride: usize,
	src: &Plane,
	c: usize,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mv: [i32; 2],
) {
	if c == 0 {
		mc::predict(kernels, dst, stride, src, x, y, w, h, mv[0], mv[1]);
	} else {
		chroma_padded(dst, stride, src, x, y, w, h, mv);
	}
}

/// [`chroma`] from a reference picture's padded plane: straight from its samples where the block's
/// footprint stays inside the padding, which replicates the edges as [`chroma`]'s clipping does,
/// and through [`chroma`] elsewhere.
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
pub(crate) fn chroma_padded(
	dst: &mut [u8],
	stride: usize,
	src: &Plane,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mv: [i32; 2],
) {
	let (ix, iy) = (x as i64 + i64::from(mv[0] >> 3), y as i64 + i64::from(mv[1] >> 3));
	let pad = PAD as i64;
	// The footprint is one sample wider and taller than the block.
	if ix < -pad
		|| iy < -pad
		|| ix + w as i64 + 1 > src.width as i64 + pad
		|| iy + h as i64 + 1 > src.height as i64 + pad
	{
		chroma(dst, stride, src, x, y, w, h, mv);
		return;
	}
	let (fx, fy) = ((mv[0] & 7) as u16, (mv[1] & 7) as u16);
	let weights = [(8 - fx) * (8 - fy), fx * (8 - fy), (8 - fx) * fy, fx * fy];
	let at = (iy + pad) as usize * src.stride + (ix + pad) as usize;
	match w {
		8 => chroma_rows::<8>(dst, stride, &src.data, at, src.stride, h, weights),
		4 => chroma_rows::<4>(dst, stride, &src.data, at, src.stride, h, weights),
		2 => chroma_rows::<2>(dst, stride, &src.data, at, src.stride, h, weights),
		w => unreachable!("no {w}-wide chroma block"),
	}
}

/// 8-266's weighted sum over `h` rows of `W`, from the footprint at `at` in `src`.
#[inline(always)]
fn chroma_rows<const W: usize>(
	dst: &mut [u8],
	stride: usize,
	src: &[u8],
	at: usize,
	src_stride: usize,
	h: usize,
	[a, b, c, d]: [u16; 4],
) {
	let row = |r: usize, dx: usize| -> &[u8; W] { src[at + r * src_stride + dx..][..W].try_into().expect("W samples") };
	for y in 0..h {
		let (r0, r0x, r1, r1x) = (row(y, 0), row(y, 1), row(y + 1, 0), row(y + 1, 1));
		let out: &mut [u8; W] = (&mut dst[y * stride..y * stride + W]).try_into().expect("W samples");
		for x in 0..W {
			let v = a * u16::from(r0[x]) + b * u16::from(r0x[x]) + c * u16::from(r1[x]) + d * u16::from(r1x[x]);
			out[x] = ((v + 32) >> 6) as u8;
		}
	}
}

/// 4:2:0 chroma sample interpolation (8.4.2.2.2): the `w` by `h` block at (`x`, `y`) from
/// `src`, displaced by the luma vector `mv`, in eighth chroma samples, into `dst` with rows
/// `stride` apart.
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
pub(in crate::decode) fn chroma(
	dst: &mut [u8],
	stride: usize,
	src: &Plane,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mv: [i32; 2],
) {
	let (fx, fy) = (mv[0] & 7, mv[1] & 7);
	let (ix, iy) = (x as i32 + (mv[0] >> 3), y as i32 + (mv[1] >> 3));
	let (maxx, maxy) = (src.width as i32 - 1, src.height as i32 - 1);
	let sample = |sx: i32, sy: i32| -> i32 {
		let (sx, sy) = (sx.clamp(0, maxx) as usize, sy.clamp(0, maxy) as usize);
		src.data[(sy + PAD) * src.stride + sx + PAD].into()
	};
	for by in 0..h {
		for bx in 0..w {
			let (sx, sy) = (ix + bx as i32, iy + by as i32);
			let v = (8 - fx) * (8 - fy) * sample(sx, sy)
				+ fx * (8 - fy) * sample(sx + 1, sy)
				+ (8 - fx) * fy * sample(sx, sy + 1)
				+ fx * fy * sample(sx + 1, sy + 1);
			dst[by * stride + bx] = ((v + 32) >> 6) as u8;
		}
	}
}

/// Calls `f` with the block width `w` a constant in each arm, so once `f` is inlined each row is
/// a fixed-length loop the compiler vectorizes.
#[inline(always)]
fn by_width(w: usize, f: impl FnOnce(usize)) {
	match w {
		16 => f(16),
		8 => f(8),
		4 => f(4),
		2 => f(2),
		w => unreachable!("no {w}-wide block"),
	}
}

/// List `l`'s explicitly weighted samples (8-218, 8-219), in place over `h` rows of `w` from
/// `data[0]`, `stride` apart.
#[inline(always)]
fn weight1(w: usize, data: &mut [u8], stride: usize, h: usize, wt: Weights, l: usize) {
	// With logWD 0 the rounding term is 0 and the shift nothing, so one expression serves both.
	let round = (1 << wt.log_wd) >> 1;
	let (scale, offset) = (wt.w[l], wt.o[l]);
	for row in 0..h {
		for p in &mut data[row * stride..row * stride + w] {
			*p = (((i32::from(*p) * scale + round) >> wt.log_wd) + offset).clamp(0, 255) as u8;
		}
	}
}

/// Two lists' weighted samples (8-220) of `a` and `b`, rows 16 apart, into `h` rows of `w` from
/// `data[0]`, `stride` apart.
#[inline(always)]
fn weight2(w: usize, data: &mut [u8], stride: usize, a: &[u8; 256], b: &[u8; 256], h: usize, wt: Weights) {
	let round = 1 << wt.log_wd;
	let offset = (wt.o[0] + wt.o[1] + 1) >> 1;
	for row in 0..h {
		let out = &mut data[row * stride..row * stride + w];
		let (a, b) = (&a[16 * row..16 * row + w], &b[16 * row..16 * row + w]);
		for ((o, &a), &b) in out.iter_mut().zip(a).zip(b) {
			let v = ((i32::from(a) * wt.w[0] + i32::from(b) * wt.w[1] + round) >> (wt.log_wd + 1)) + offset;
			*o = v.clamp(0, 255) as u8;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::encode::tests::Rng;

	/// Chroma read straight from a padded plane matches [`chroma`]'s clipping, for every block size and vectors inside, across, and past the padding.
	#[test]
	fn padded_chroma_matches_clipped() {
		let mut rng = Rng::new(4);
		for _ in 0..5_000 {
			let (width, height) = (8 + rng.below(24) as usize, 8 + rng.below(24) as usize);
			let mut plane = Plane::new(width, height);
			for y in 0..height {
				for x in 0..width {
					plane.data[(y + PAD) * plane.stride + x + PAD] = rng.next() as u8;
				}
			}
			plane.extend();
			let w = [2, 4, 8][rng.below(3) as usize];
			let h = [2, 4, 8][rng.below(3) as usize];
			let x = rng.below((width - w + 1) as u64) as usize;
			let y = rng.below((height - h + 1) as u64) as usize;
			let reach = 8 * (PAD as i32 + 40);
			let mv = [0; 2].map(|_| rng.below(2 * reach as u64) as i32 - reach);
			let (mut want, mut got) = ([0u8; 64], [0u8; 64]);
			chroma(&mut want, 8, &plane, x, y, w, h, mv);
			chroma_padded(&mut got, 8, &plane, x, y, w, h, mv);
			assert_eq!(got, want, "{w}x{h} at ({x}, {y}), mv {mv:?}");
		}
	}
}
