#![no_main]

use libfuzzer_sys::fuzz_target;

#[global_allocator]
static ALLOCATOR: kodecs_pipewire::fuzz::Counting = kodecs_pipewire::fuzz::Counting;

fuzz_target!(|data: &[u8]| {
	kodecs_pipewire::fuzz::spa_pod(data);
});
