use super::copy_plane;

#[test]
fn a_plane_copies_without_its_padding() {
	// Two rows of three bytes at offset 1, with a pitch of four.
	let src = [0, 1, 2, 3, 0, 4, 5, 6];
	let mut dst = [0; 6];
	copy_plane(&mut dst, &src, 1, 4, 3, 2).expect("the plane holds both rows");
	assert_eq!(dst, [1, 2, 3, 4, 5, 6]);
}

/// The driver picks the offset and pitch, so a plane past the address space is refused, not wrapped.
#[test]
fn a_plane_past_usize_is_refused() {
	let src = [0; 64];
	let mut dst = [0; 8];
	for (offset, pitch) in [(usize::MAX, 4), (0, usize::MAX), (usize::MAX - 4, 2)] {
		copy_plane(&mut dst, &src, offset, pitch, 2, 4).expect_err("an overflowing plane must be refused");
	}
}

#[test]
fn a_plane_larger_than_its_destination_is_refused() {
	let src = [0; 64];
	let mut dst = [0; 7];
	copy_plane(&mut dst, &src, 0, 4, 2, 4).expect_err("eight bytes do not fit seven");
}
