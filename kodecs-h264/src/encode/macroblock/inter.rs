//! One list 0 reference and one 16x16 partition per inter macroblock.

use super::{Around, Coder, at, residual, satd, ue_bits};
use crate::decode::macroblock::{Kind, MVD_MAX, MVD_MIN, Mb, raster};
use crate::decode::mc;
use crate::decode::picture::{Motion, Picture};
use crate::decode::slice::inter::chroma;
use crate::encode::transform::quant4x4;
use crate::syntax::Error;

type Mv = [i32; 2];

pub(super) struct Predictors {
	pub skip: Mv,
	mvp: Mv,
	spatial: [Mv; 3],
}

impl Predictors {
	/// 8.4.1.3 for a single reference. Each neighbour has just one vector.
	pub fn new(motion: &Motion, around: &Around) -> Self {
		let neighbours = [around.a, around.b, around.c.or(around.d)];
		let vectors = neighbours.map(|n| {
			n.filter(|&n| !motion.intra[n])
				.map(|n| motion.mv[n][0][0].map(i32::from))
		});
		let spatial = vectors.map(Option::unwrap_or_default);
		let mvp = match vectors {
			[Some(v), None, None] | [None, Some(v), None] | [None, None, Some(v)] => v,
			_ => std::array::from_fn(|i| {
				let [a, b, c] = spatial.map(|v| v[i]);
				c.clamp(a.min(b), a.max(b))
			}),
		};
		// P_Skip (8.4.1.1) uses zero at the top or left edge, or beside a
		// stationary inter neighbour. An intra neighbour does not count as still.
		let still = around.a.is_none() || around.b.is_none() || vectors[..2].contains(&Some([0, 0]));
		Self {
			skip: if still { [0, 0] } else { mvp },
			mvp,
			spatial,
		}
	}
}

pub(super) struct Candidate<'a> {
	reference: &'a Picture,
	pub cost: u32,
	pub mv: Mv,
	mvp: Mv,
}

impl Coder<'_> {
	fn predict_luma(&mut self, addr: usize, reference: &Picture, mv: Mv) {
		let (x, y) = self.origin(addr);
		let dst = &mut self.pic.planes[0];
		let start = at(dst, x, y);
		mc::predict(
			self.kernels,
			&mut dst.data[start..],
			dst.stride,
			&reference.planes[0],
			x,
			y,
			16,
			16,
			mv[0],
			mv[1],
		);
	}

	fn predict_chroma(&mut self, addr: usize, reference: &Picture, mv: Mv) {
		let (x, y) = self.origin(addr);
		for c in 1..3 {
			let dst = &mut self.pic.planes[c];
			let start = at(dst, x / 2, y / 2);
			chroma(
				&mut dst.data[start..],
				dst.stride,
				&reference.planes[c],
				x / 2,
				y / 2,
				8,
				8,
				mv,
			);
		}
	}

	/// Stop at the first nonzero luma block. When all three planes quantize
	/// to zero the prediction already in the picture is the reconstruction.
	pub(super) fn probe_skip(&mut self, addr: usize, reference: &Picture, mv: Mv) -> bool {
		self.predict_luma(addr, reference, mv);
		let (x, y) = self.origin(addr);
		for i in 0..16 {
			let w = residual(self.src, &self.pic.planes[0], 0, x + 4 * (i % 4), y + 4 * (i / 4));
			if quant4x4(&w, self.qp, 0, &mut [0; 16]) != 0 {
				return false;
			}
		}
		self.predict_chroma(addr, reference, mv);
		let mut mb = Mb::new();
		self.quant_chroma(addr, &mut mb);
		mb.cbp == 0
	}

	/// Search in quarter-sample units. Integer predictors lead a small diamond,
	/// then the best full sample competes with the unrounded predictor before refinement.
	pub(super) fn search<'a>(&mut self, addr: usize, reference: &'a Picture, predictors: Predictors) -> Candidate<'a> {
		let (x, y) = self.origin(addr);
		let Predictors {
			mvp,
			spatial: [a, b, c],
			..
		} = predictors;
		let temporal = reference.motion.mv[addr][0][0].map(i32::from);
		let range = [8192, self.max_vmv];
		let mut best = Candidate {
			reference,
			cost: u32::MAX,
			mv: [0, 0],
			mvp,
		};
		let mut try_mv = |best: &mut Candidate<'_>, mv: Mv| {
			if (0..2)
				.any(|i| !(-range[i]..range[i]).contains(&mv[i]) || !(MVD_MIN..=MVD_MAX).contains(&(mv[i] - mvp[i])))
			{
				return;
			}
			self.predict_luma(addr, reference, mv);
			// se(v) has the same length for either sign.
			let bits = ue_bits(2 * mv[0].abs_diff(mvp[0])) + ue_bits(2 * mv[1].abs_diff(mvp[1]));
			let cost = satd(self.src, &self.pic.planes[0], 0, x, y, 16, 16) + self.lambda * bits;
			if cost < best.cost {
				best.mv = mv;
				best.cost = cost;
			}
		};
		let seeds =
			[mvp, a, b, c, temporal, [0, 0]].map(|v| std::array::from_fn(|i| ((v[i] + 2) & !3).min(range[i] - 4)));
		for (i, &mv) in seeds.iter().enumerate() {
			if !seeds[..i].contains(&mv) {
				try_mv(&mut best, mv);
			}
		}
		for (step, steps) in [(4, 16), (2, 2), (1, 2)] {
			if step == 2 && mvp != best.mv {
				try_mv(&mut best, mvp);
			}
			for _ in 0..steps {
				let [x, y] = best.mv;
				for mv in [[x - step, y], [x + step, y], [x, y - step], [x, y + step]] {
					try_mv(&mut best, mv);
				}
				if best.mv == [x, y] {
					break;
				}
			}
		}
		best
	}

	/// Rebuild the winning prediction after trying intra modes, then code its residual.
	pub(super) fn inter(&mut self, addr: usize, candidate: &Candidate<'_>) -> Result<Mb, Error> {
		let Candidate { reference, mv, mvp, .. } = *candidate;
		self.predict_luma(addr, reference, mv);
		self.predict_chroma(addr, reference, mv);
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::Inter16x16;
		mb.mvd[0][0][0] = [mv[0] - mvp[0], mv[1] - mvp[1]];
		for blk in 0..16 {
			let at = raster(blk);
			self.luma4x4(&mut mb, blk, x0 + 4 * (at % 4), y0 + 4 * (at / 4))?;
		}
		self.chroma_residual(addr, &mut mb)?;
		Ok(mb)
	}
}
