use super::*;
use crate::decode::cavlc;
use crate::decode::macroblock::parse;
use crate::encode::test::Rng;
use crate::syntax::BitReader;

/// What was written, with a stop bit so a reader sees where it ends.
fn reader(w: BitWriter) -> Vec<u8> {
	w.trailing()
}

/// A coefficient: mostly zero, often ±1, sometimes large, rarely past what CAVLC codes.
fn coefficient(rng: &mut Rng, big: bool) -> i32 {
	let magnitude = match rng.below(16) {
		0..8 => 0,
		8..12 => 1,
		12..15 => rng.below(20) as i32,
		_ if big => rng.below(3000) as i32,
		_ => rng.below(200) as i32,
	};
	if rng.below(2) == 0 { magnitude } else { -magnitude }
}

/// Every block the writer codes reads back the same, in every nC class and block kind, and
/// a level past `level_prefix` 15 is refused rather than miscoded.
#[test]
fn residual_blocks_round_trip() {
	let mut rng = Rng::new(4);
	let mut refused = 0;
	for n in 0..20_000 {
		let kind = [Block::Full, Block::Ac, Block::ChromaDc][n % 3];
		let nc = if kind == Block::ChromaDc {
			-1
		} else {
			rng.below(17) as i32
		};
		let mut coeff = [0i32; 16];
		for c in &mut coeff[..kind.max()] {
			*c = coefficient(&mut rng, n % 7 == 0);
		}
		let mut w = BitWriter::default();
		let total = match residual_block(&mut w, nc, kind, &coeff) {
			Ok(total) => total,
			Err(Error::Range) => {
				refused += 1;
				assert!(coeff.iter().any(|c| c.abs() > 2000), "{coeff:?} refused");
				continue;
			}
			Err(err) => panic!("{err}"),
		};
		let bits = w.len();
		let data = reader(w);
		let mut r = BitReader::rbsp(&data, false).unwrap();
		let mut back = [0i32; 16];
		assert_eq!(
			cavlc::residual_block(&mut r, nc, kind, false, &mut back),
			Ok(total),
			"{coeff:?}"
		);
		assert_eq!(back, coeff, "nc {nc} {kind:?}");
		assert_eq!(r.position(), bits, "{coeff:?}");
	}
	assert!(refused > 0, "no level past CAVLC's range was tried");
}

/// A random macroblock, `P_L0_16x16` among them in P slices, its counts consistent with its
/// coefficients.
fn random_mb(rng: &mut Rng, ctx: &Context) -> Mb {
	let mut mb = Mb::new();
	match rng.below(if ctx.p && !ctx.b { 6 } else { 5 }) {
		0 => {
			mb.kind = Kind::Pcm;
			mb.pcm = std::array::from_fn(|_| rng.below(256) as u8);
			mb.total = [16; 24];
			return mb;
		}
		1 | 2 => {
			mb.kind = Kind::INxN;
			for rem in &mut mb.rem_modes {
				*rem = rng.below(9) as i8 - 1;
			}
			mb.cbp = CBP_INTRA[rng.below(48) as usize];
		}
		5 => {
			mb.kind = Kind::Inter16x16;
			mb.mvd[0][0][0] = [0; 2].map(|_| coefficient(rng, true));
			mb.cbp = CBP_INTER[rng.below(48) as usize];
		}
		_ => {
			mb.kind = Kind::I16x16(rng.below(4) as u8);
			mb.cbp = if rng.below(2) == 0 { 0 } else { 15 } | (rng.below(3) as u8) << 4;
			for dc in &mut mb.dc {
				*dc = coefficient(rng, false);
			}
		}
	}
	if mb.kind.intra() {
		mb.chroma_mode = rng.below(4) as u8;
	}
	if mb.cbp != 0 || matches!(mb.kind, Kind::I16x16(_)) {
		mb.qp_delta = rng.below(52) as i32 - 26;
	}
	let max = if matches!(mb.kind, Kind::I16x16(_)) { 15 } else { 16 };
	for blk in 0..16 {
		if mb.cbp & (1 << (blk / 4)) != 0 {
			for c in &mut mb.luma[blk][..max] {
				*c = coefficient(rng, false);
			}
			mb.total[raster(blk)] = mb.luma[blk].iter().filter(|&&c| c != 0).count() as u8;
		}
	}
	if mb.cbp >> 4 != 0 {
		for dc in mb.chroma_dc.iter_mut().flatten() {
			*dc = coefficient(rng, false);
		}
	}
	if mb.cbp >> 4 == 2 {
		for c in 0..2 {
			for blk in 0..4 {
				for v in &mut mb.chroma_ac[c][blk][..15] {
					*v = coefficient(rng, false);
				}
				mb.total[16 + 4 * c + blk] = mb.chroma_ac[c][blk].iter().filter(|&&v| v != 0).count() as u8;
			}
		}
	}
	mb
}

/// Every macroblock the writer codes parses back to itself, intra ones in I, P, and B slices
/// and inter ones in P slices with one reference, beside any neighbours.
#[test]
fn macroblocks_round_trip() {
	let mut rng = Rng::new(5);
	for n in 0..5000 {
		let side = |rng: &mut Rng| std::array::from_fn(|_| rng.below(18) as i8 - 1);
		let ctx = Context {
			p: n % 3 > 0,
			b: n % 3 == 2,
			transform_8x8: false,
			direct_8x8: false,
			extended_levels: false,
			refs: [1, 1],
			left: side(&mut rng),
			top: side(&mut rng),
		};
		let mb = random_mb(&mut rng, &ctx);
		let mut w = BitWriter::default();
		// An offset start, so PCM's alignment has bits to fill.
		for _ in 0..n % 8 {
			w.bit(true);
		}
		write(&mut w, &ctx, &mb).unwrap();
		let data = reader(w);
		let mut r = BitReader::rbsp(&data, false).unwrap();
		r.skip_bits(n % 8).unwrap();
		let mut back = Mb::new();
		parse(&mut r, &ctx, &mut back).unwrap();
		assert_eq!(format!("{back:?}"), format!("{mb:?}"));
		assert!(!r.more_data(), "{:?}", mb.kind);
	}
}
