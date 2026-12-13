use super::*;
use crate::encode::test::Rng;

/// Every pattern of coded luma blocks with one motion, compared with the per-block rule.
#[test]
fn uniform_strengths() {
	let mut motion = Motion::new();
	motion.reset(1);
	motion.refs[0][0] = [1; 4];
	let mut mbs = Mbs::default();
	mbs.reset(1, 1);
	for transform in [false, true] {
		mbs.transform_8x8[0] = transform;
		for coded in 0..=u16::MAX {
			mbs.coded[0] = coded;
			let [vertical, horizontal] = strengths(&motion, &mbs, 0, [false; 2]);
			let q = Block::new(&motion, &mbs, 0);
			for block in 0..16 {
				let (x, y) = (block % 4, block / 4);
				let expected = |edge, distance| {
					if edge == 0 || (transform && edge != 2) {
						0
					} else {
						q.strength(block - distance, &q, block)
					}
				};
				assert_eq!(vertical[x][y], expected(x, 1), "vertical, coded {coded:#06x}");
				assert_eq!(horizontal[y][x], expected(y, 4), "horizontal, coded {coded:#06x}");
			}
		}
	}
}

/// At indexA 16, all weak strengths have tC0 = 0. Only bS 0 leaves the
/// boundary alone. The other quarters still get a nonzero tC on both planes.
#[test]
fn zero_tc0() {
	let edge = Edge::new([0, 1, 2, 3], 16, 16);
	let line = [100, 100, 100, 100, 103, 103, 103, 103];
	let filtered = [100, 100, 100, 101, 102, 103, 103, 103];
	let mut data = [line; 16];
	edge.filter::<16, false>(data.as_flattened_mut(), 4, 8, false);
	assert_eq!(data[..4], [line; 4]);
	assert_eq!(data[4..], [filtered; 12]);

	let mut data = [line; 8];
	edge.filter::<8, true>(data.as_flattened_mut(), 4, 8, false);
	assert_eq!(data[..2], [line; 2]);
	assert_eq!(data[2..], [filtered; 6]);
}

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

/// Identical Cb and Cr steps. At QP 22 the negative offset disables the
/// filter and the positive one lets the weak edge move by two samples.
#[test]
fn chroma_offsets() {
	let mut motion = Motion::new();
	motion.reset(1);
	motion.intra[0] = true;
	let mut mbs = Mbs::default();
	mbs.reset(1, 1);
	mbs.qp[0] = 22;
	for offsets in [[12, 12], [12, -12], [-12, 12]] {
		let params = SliceParams {
			disable: 0,
			alpha_offset: 0,
			beta_offset: 0,
			chroma_qp_offset: offsets,
		};
		let mut plane = Plane::new(8, 8);
		let at = PAD * plane.stride + PAD;
		for y in 0..8 {
			let start = at + y * plane.stride;
			plane.data[start..start + 4].fill(100);
			plane.data[start + 4..start + 8].fill(104);
		}
		let mut planes = [Plane::new(16, 16), plane.clone(), plane];
		row(&mut planes, &motion, &mbs, &[params], 0);
		for (plane, offset) in planes[1..].iter().zip(offsets) {
			let want = if offset > 0 { [102, 102] } else { [100, 104] };
			assert_eq!(&plane.data[at + 3..at + 5], &want, "offsets {offsets:?}");
		}
	}
}
