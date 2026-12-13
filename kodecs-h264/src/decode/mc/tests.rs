use super::*;

/// Verus checks the contract only at this crate's calls: a call it never saw panics instead.
#[test]
#[should_panic(expected = "outside the kernels' contract")]
fn filter_refuses_a_short_destination() {
	let src = vec![0u8; 64 * 64];
	let mut dst = [0u8; 16];
	filter(&Kernels::detect(), Filter::Hv, &mut dst, 16, &src, 0, 64, 16, 16);
}

/// Padding replicates the nearest picture sample, as 8-228 and 8-229 clip coordinates.
#[test]
fn extend_replicates_edges() {
	let mut rng = crate::encode::tests::Rng::new(3);
	for (width, height) in [(1, 1), (3, 5), (16, 16), (37, 9)] {
		let mut plane = Plane::new(width, height);
		for y in 0..height {
			for x in 0..width {
				plane.data[(y + PAD) * plane.stride + x + PAD] = rng.next() as u8;
			}
		}
		plane.extend();
		for row in 0..height + 2 * PAD {
			for col in 0..plane.stride {
				let sy = row.saturating_sub(PAD).min(height - 1);
				let sx = col.saturating_sub(PAD).min(width - 1);
				assert_eq!(
					plane.data[row * plane.stride + col],
					plane.data[(sy + PAD) * plane.stride + sx + PAD],
					"{width}x{height} at ({col}, {row})"
				);
			}
		}
	}
}
