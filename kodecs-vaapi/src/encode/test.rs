use super::coded_size;

#[test]
fn a_coded_buffer_holds_three_bytes_per_macroblock_pixel_and_headers() {
	assert_eq!(coded_size((1920, 1080)).expect("a 1080p size"), 3 * 1920 * 1088 + 65536);
}

#[test]
fn a_size_past_usize_or_u32_is_refused() {
	coded_size((u32::MAX, 16)).expect_err("a width past u32 once rounded up");
	#[cfg(target_pointer_width = "64")]
	coded_size((u32::MAX - 15, u32::MAX - 15)).expect_err("three times the area overflows usize");
}
