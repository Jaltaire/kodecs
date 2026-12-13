//! Each codec kernel alone, on fixed input, on the target's baseline and, for those that
//! dispatch, with the CPU's widest SIMD that kernels use: `swole sim` counts the instructions
//! the wider build saves.
//!
//! Run with `just bench -- -p kodecs-opus --bench kernels`.

use kodecs_opus::internals::{Kernel, Workload};
use swole::bench;

#[bench(args = Kernel::all(), setup = Workload::new, items = Kernel::items)]
fn kernel(workload: &mut Workload) -> u64 {
	workload.run()
}

fn main() {
	swole::main();
}
