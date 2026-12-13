//! The Opus encoder's own kernels on fixed input, for [`crate::internals`].

use super::mlp::gemm_accum;
use super::mlp_data::LAYER1;
use crate::kernels::noise;

/// Multiply-adds in one gate of the tonality analysis's GRU, its largest products.
pub(crate) const GEMM: usize = LAYER1.neurons * LAYER1.inputs;

/// One GRU gate's input product, which the tonality analysis runs three times a frame.
pub(crate) fn gemm() -> Box<dyn FnMut() -> u64> {
	let rows = LAYER1.neurons;
	let x = noise(LAYER1.inputs, 10);
	let mut out = vec![0.0; rows];
	Box::new(move || {
		out.fill(0.0);
		gemm_accum(&mut out, LAYER1.input_weights, rows, 3 * rows, &x);
		u64::from(out[rows / 2].to_bits())
	})
}
