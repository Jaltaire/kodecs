//! The CABAC macroblock layer (7.3.5 with `entropy_coding_mode_flag` set): each syntax
//! element's context from the neighbouring macroblocks (9.3.3.1.1), parsed into an [`Mb`].

use super::{Around, Slice, part8};
use crate::decode::cabac::{Cat, Engine};
use crate::decode::macroblock::{Kind, Mb, b_mb_type, b_sub_mb_type, partitions, raster, sub_partitions};
use crate::syntax::{Error, SliceType};

impl Slice<'_> {
	/// Parses `macroblock_layer()` of a macroblock that isn't skipped into `mb`, leaving the
	/// motion syntax's contexts for its neighbours in `mvd_ctx` and `ref_ctx`.
	pub(super) fn parse_cabac(&mut self, e: &mut Engine, around: &Around, mb: &mut Mb) -> Result<(), Error> {
		*mb = Mb::new();
		self.mvd_ctx = [[[0; 2]; 16]; 2];
		self.ref_ctx = [0; 2];
		let mbs = &*self.mbs;
		let count = |f: &dyn Fn(usize) -> bool| [around.a, around.b].into_iter().flatten().filter(|&n| f(n)).count();
		let transform_context = count(&|n| mbs.transform_8x8[n]);
		let intra_type = match self.kind {
			SliceType::I => Some(e.mb_type_i(3, count(&|n| !mbs.i_nxn[n]))),
			SliceType::P => match e.mb_type_p() {
				Some(t) => {
					mb.kind = match t {
						0 => Kind::Inter16x16,
						1 => Kind::Inter16x8,
						2 => Kind::Inter8x16,
						_ => Kind::Inter8x8 { ref0: false },
					};
					None
				}
				None => Some(e.mb_type_i(17, 0)),
			},
			_ => match e.mb_type_b(count(&|n| !mbs.skip[n] && !mbs.direct[n])) {
				Some(0) => {
					mb.kind = Kind::Direct;
					mb.pred = [0; 4];
					None
				}
				Some(22) => {
					mb.kind = Kind::Inter8x8 { ref0: false };
					None
				}
				Some(t) => {
					let (kind, pred) = b_mb_type(t);
					mb.kind = kind;
					mb.pred = [pred[0], pred[1], 0, 0];
					None
				}
				None => Some(e.mb_type_i(32, 0)),
			},
		};
		match intra_type {
			Some(25) => {
				mb.kind = Kind::Pcm;
				e.pcm(&mut mb.pcm)?;
				mb.total = [16; 24];
				return Ok(());
			}
			Some(t) => {
				if t == 0 {
					mb.kind = Kind::INxN;
					mb.transform_8x8 = self.transform_8x8 && e.transform_8x8(transform_context);
					let blocks = if mb.transform_8x8 { 4 } else { 16 };
					for mode in &mut mb.rem_modes[..blocks] {
						*mode = e.intra_nxn_mode();
					}
				} else {
					let t = (t - 1) as u8;
					mb.kind = Kind::I16x16(t % 4);
					mb.cbp = ((t / 4) % 3) * 16 + if t >= 12 { 15 } else { 0 };
				}
				mb.chroma_mode = e.chroma_mode(count(&|n| mbs.chroma_mode[n] != 0));
			}
			None => {
				if mb.kind != Kind::Direct {
					self.motion_syntax(e, around, mb)?;
				}
			}
		}

		let i16x16 = matches!(mb.kind, Kind::I16x16(_));
		if !i16x16 {
			let mbs = &*self.mbs;
			let luma = e.cbp_luma(|b8, bins| {
				// A neighbouring 8x8 block counts when it has no coefficients (9.3.3.1.1.4).
				let a = if b8 % 2 == 1 {
					(bins >> (b8 - 1)) & 1 == 0
				} else {
					around.a.is_some_and(|n| (mbs.cbp[n] >> (b8 + 1)) & 1 == 0)
				};
				let b = if b8 >= 2 {
					(bins >> (b8 - 2)) & 1 == 0
				} else {
					around.b.is_some_and(|n| (mbs.cbp[n] >> (b8 + 2)) & 1 == 0)
				};
				usize::from(a) + 2 * usize::from(b)
			});
			let chroma = |bin: usize| {
				let cond = |n: Option<usize>| {
					n.is_some_and(|n| {
						let c = mbs.cbp[n] >> 4;
						if bin == 0 { c != 0 } else { c == 2 }
					})
				};
				usize::from(cond(around.a)) + 2 * usize::from(cond(around.b))
			};
			let chroma = e.cbp_chroma([chroma(0), chroma(1)]);
			mb.cbp = luma | chroma << 4;
			if mb.inter_transform_8x8(self.transform_8x8, self.direct_8x8) {
				mb.transform_8x8 = e.transform_8x8(transform_context);
			}
		}
		if mb.cbp == 0 && !i16x16 {
			return Ok(());
		}
		mb.qp_delta = e.qp_delta(usize::from(self.last_qp_delta != 0))?;
		self.residual_cabac(e, around, mb)
	}

	/// The motion syntax of a partitioned inter macroblock: `mb_pred()` or `sub_mb_pred()`
	/// (7.3.5.1, 7.3.5.2).
	fn motion_syntax(&mut self, e: &mut Engine, around: &Around, mb: &mut Mb) -> Result<(), Error> {
		let active = [self.refs[0].len() as u8, self.refs[1].len() as u8];
		// The current macroblock's reference indices by list and 8x8 block, -1 where a block
		// has none yet or doesn't use the list.
		let mut cur = [[-1i8; 4]; 2];
		if let Kind::Inter8x8 { .. } = mb.kind {
			for i in 0..4 {
				if self.kind == SliceType::B {
					let (pred, shape) = b_sub_mb_type(e.sub_mb_type_b());
					mb.pred[i] = pred;
					mb.sub[i] = shape;
				} else {
					mb.sub[i] = e.sub_mb_type_p();
				}
			}
			for l in 0..2 {
				for i in 0..4 {
					if mb.pred[i] & (1 << l) != 0 {
						let r = self.ref_idx_cabac(e, around, &cur, l, 2 * (i % 2), 2 * (i / 2), active[l])?;
						mb.ref_idx[l][i] = r;
						cur[l][i] = r as i8;
					}
				}
			}
			for l in 0..2 {
				for i in 0..4 {
					if mb.pred[i] & (1 << l) == 0 {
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
						mb.mvd[l][i][s] = self.mvd_cabac(e, around, l, (bx + sx, by + sy, w, h))?;
					}
				}
			}
		} else {
			let parts = partitions(mb.kind);
			let geometry = |i: usize| match mb.kind {
				Kind::Inter16x8 => (0, 2 * i, 4, 2),
				Kind::Inter8x16 => (2 * i, 0, 2, 4),
				_ => (0, 0, 4, 4),
			};
			for l in 0..2 {
				for i in 0..parts {
					if mb.pred[i] & (1 << l) == 0 {
						continue;
					}
					let (x, y, w, h) = geometry(i);
					let r = self.ref_idx_cabac(e, around, &cur, l, x, y, active[l])?;
					mb.ref_idx[l][i] = r;
					for by in (y..y + h).step_by(2) {
						for bx in (x..x + w).step_by(2) {
							cur[l][part8(bx, by)] = r as i8;
						}
					}
				}
			}
			for l in 0..2 {
				for i in 0..parts {
					if mb.pred[i] & (1 << l) != 0 {
						mb.mvd[l][i][0] = self.mvd_cabac(e, around, l, geometry(i))?;
					}
				}
			}
		}
		for (l, cur) in cur.iter().enumerate() {
			for (b8, &r) in cur.iter().enumerate() {
				if r > 0 {
					self.ref_ctx[l] |= 1 << b8;
				}
			}
		}
		Ok(())
	}

	/// `ref_idx_lX` of the partition whose top-left 4x4 block is (`x`, `y`), given the current
	/// macroblock's indices so far (9.3.3.1.1.6). A list of one entry codes none.
	#[expect(clippy::too_many_arguments, reason = "a partition's list, position, and context")]
	fn ref_idx_cabac(
		&self,
		e: &mut Engine,
		around: &Around,
		cur: &[[i8; 4]; 2],
		l: usize,
		x: usize,
		y: usize,
		active: u8,
	) -> Result<u8, Error> {
		if active <= 1 {
			return Ok(0);
		}
		let cond = |nx: isize, ny: isize| -> usize {
			if nx >= 0 && ny >= 0 {
				return usize::from(cur[l][part8(nx as usize, ny as usize)] > 0);
			}
			let (n, bx, by) = if nx < 0 {
				(around.a, 3, ny as usize)
			} else {
				(around.b, nx as usize, 3)
			};
			n.map_or(0, |n| usize::from((self.mbs.ref_ctx[n][l] >> part8(bx, by)) & 1))
		};
		let (x, y) = (x as isize, y as isize);
		e.ref_idx(cond(x - 1, y) + 2 * cond(x, y - 1), active)
	}

	/// `mvd_lX` of the (sub-)partition of `(x, y, w, h)` 4x4 blocks (9.3.3.1.1.7), recording its
	/// magnitude in `mvd_ctx` for the partitions after it.
	fn mvd_cabac(
		&mut self,
		e: &mut Engine,
		around: &Around,
		l: usize,
		(x, y, w, h): (usize, usize, usize, usize),
	) -> Result<[i32; 2], Error> {
		let mut mvd = [0i32; 2];
		for (comp, out) in mvd.iter_mut().enumerate() {
			let abs = |nx: isize, ny: isize| -> u32 {
				if nx >= 0 && ny >= 0 {
					return self.mvd_ctx[l][nx as usize + 4 * ny as usize][comp].into();
				}
				let (n, at) = if nx < 0 {
					(around.a, 3 + 4 * ny as usize)
				} else {
					(around.b, nx as usize + 12)
				};
				n.map_or(0, |n| self.mbs.mvd[n][l][at][comp].into())
			};
			let (xi, yi) = (x as isize, y as isize);
			let sum = abs(xi - 1, yi) + abs(xi, yi - 1);
			let inc = if sum < 3 {
				0
			} else if sum > 32 {
				2
			} else {
				1
			};
			*out = e.mvd(if comp == 0 { 40 } else { 47 }, inc)?;
		}
		let saturated = mvd.map(|v| v.unsigned_abs().min(255) as u8);
		for by in y..y + h {
			for bx in x..x + w {
				self.mvd_ctx[l][bx + 4 * by] = saturated;
			}
		}
		Ok(mvd)
	}

	/// `residual()` with CABAC (7.3.5.3), each block's `coded_block_flag` context from its
	/// neighbours (9.3.3.1.1.9).
	fn residual_cabac(&self, e: &mut Engine, around: &Around, mb: &mut Mb) -> Result<(), Error> {
		let mbs = &*self.mbs;
		// An unavailable neighbour counts as coded for an intra macroblock and not for an inter one.
		let missing = usize::from(mb.kind.intra());
		let dc = |n: Option<usize>, bit: u8| n.map_or(missing, |n| usize::from((mbs.dc_coded[n] >> bit) & 1));
		let mut block = [0i32; 16];
		let i16x16 = matches!(mb.kind, Kind::I16x16(_));
		if i16x16 {
			let inc = dc(around.a, 0) + 2 * dc(around.b, 0);
			let n = e.residual(Cat::LumaDc, inc, &mut block)?;
			mb.dc_coded |= u8::from(n > 0);
			mb.dc = block;
		}
		if mb.transform_8x8 {
			for blk in 0..4 {
				if mb.cbp & (1 << blk) == 0 {
					continue;
				}
				let mut coeff = [0; 64];
				e.residual8x8(&mut coeff)?;
				for (i, level) in coeff.into_iter().enumerate() {
					mb.luma[4 * blk + i % 4][i / 4] = level;
				}
				// In 4:2:0 a coded 8x8 block has an inferred coded_block_flag of 1.
				// Each adjoining 4x4 block reads that flag as its neighbour's context.
				for i in 0..4 {
					mb.total[raster(4 * blk + i)] = 1;
				}
			}
		} else {
			let cat = if i16x16 { Cat::LumaAc } else { Cat::Luma };
			for blk in 0..16 {
				if mb.cbp & (1 << (blk / 4)) == 0 {
					continue;
				}
				let at = raster(blk);
				let (x, y) = (at % 4, at / 4);
				let left = if x > 0 {
					usize::from(mb.total[at - 1] > 0)
				} else {
					around.a.map_or(missing, |n| usize::from(mbs.total[n][3 + 4 * y] > 0))
				};
				let top = if y > 0 {
					usize::from(mb.total[at - 4] > 0)
				} else {
					around.b.map_or(missing, |n| usize::from(mbs.total[n][12 + x] > 0))
				};
				block = [0; 16];
				mb.total[at] = e.residual(cat, left + 2 * top, &mut block)?;
				mb.luma[blk] = block;
			}
		}

		let chroma = mb.cbp >> 4;
		if chroma == 0 {
			return Ok(());
		}
		for c in 0..2 {
			let bit = 1 + c as u8;
			let inc = dc(around.a, bit) + 2 * dc(around.b, bit);
			block = [0; 16];
			let n = e.residual(Cat::ChromaDc, inc, &mut block)?;
			mb.dc_coded |= u8::from(n > 0) << bit;
			mb.chroma_dc[c] = [block[0], block[1], block[2], block[3]];
		}
		if chroma != 2 {
			return Ok(());
		}
		for c in 0..2 {
			let base = 16 + 4 * c;
			for blk in 0..4 {
				let (x, y) = (blk % 2, blk / 2);
				let left = if x > 0 {
					usize::from(mb.total[base + blk - 1] > 0)
				} else {
					around
						.a
						.map_or(missing, |n| usize::from(mbs.total[n][base + 1 + 2 * y] > 0))
				};
				let top = if y > 0 {
					usize::from(mb.total[base + blk - 2] > 0)
				} else {
					around
						.b
						.map_or(missing, |n| usize::from(mbs.total[n][base + 2 + x] > 0))
				};
				block = [0; 16];
				mb.total[base + blk] = e.residual(Cat::ChromaAc, left + 2 * top, &mut block)?;
				mb.chroma_ac[c][blk] = block;
			}
		}
		Ok(())
	}
}
