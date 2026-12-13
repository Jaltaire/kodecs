//! Each decoder kernel alone, at every kernel set this CPU runs, on fixed inputs: a call decodes
//! 1024 codes or residual blocks, or runs a block kernel over an 8x8 grid of blocks.
//!
//! Run with `just bench -- -p kodecs-h264-harness --bench kernels`.

use kodecs_h264::internals::{Kernel, Workload};
use swole::bench;

fn workload(kernel: Kernel) -> Workload {
	Workload::new(kernel).expect("Kernel::all lists only kernels this CPU runs")
}

#[bench(args = Kernel::all(), setup = workload, before = Workload::reset, items = Kernel::items)]
fn kernel(workload: &mut Workload) -> u64 {
	workload.run()
}

fn main() {
	swole::main();
}
