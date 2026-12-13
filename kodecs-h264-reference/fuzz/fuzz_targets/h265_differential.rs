#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
	kodecs_h264_reference::h265::differential(data);
});
