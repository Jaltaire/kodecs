//! The tonality analysis's small neural network, from libopus 1.6.1's src/mlp.c.
//! Copyright (c) 2008-2011 Octasic Inc. and 2012-2017 Jean-Marc Valin.

use crate::kernels::Isa;
use crate::safe::celt::math::{max, min};

/// The widest layer.
pub(super) const MAX_NEURONS: usize = 32;

/// Weights are 8-bit integers in units of 1/128.
const WEIGHTS_SCALE: f32 = 1.0 / 128.0;

/// A fully connected layer.
pub(super) struct Dense {
	pub bias: &'static [i8],
	/// `inputs` rows of `neurons` weights.
	pub input_weights: &'static [i8],
	pub inputs: usize,
	pub neurons: usize,
	/// A sigmoid activation rather than tanh.
	pub sigmoid: bool,
}

/// A gated recurrent unit layer.
pub(super) struct Gru {
	/// The update gate's, reset gate's, and output's biases, in that order.
	pub bias: &'static [i8],
	/// `inputs` rows of `3 * neurons` weights, interleaved as the biases are.
	pub input_weights: &'static [i8],
	/// `neurons` rows of `3 * neurons` weights.
	pub recurrent_weights: &'static [i8],
	pub inputs: usize,
	pub neurons: usize,
}

/// A rational approximation of tanh, clamped to [-1, 1].
#[expect(clippy::excessive_precision, reason = "libopus's literals")]
fn tansig(x: f32) -> f32 {
	const N0: f32 = 952.528_015_14;
	const N1: f32 = 96.392_356_87;
	const N2: f32 = 0.608_630_42;
	const D0: f32 = 952.723_999_02;
	const D1: f32 = 413.368_011_47;
	const D2: f32 = 11.886_009_22;
	let x2 = x * x;
	let num = (N2 * x2 + N1) * x2 + N0;
	let den = (D2 * x2 + D1) * x2 + D0;
	let num = num * x / den;
	max(-1.0, min(1.0, num))
}

fn sigmoid(x: f32) -> f32 {
	0.5 + 0.5 * tansig(0.5 * x)
}

/// Add the product of `x` and the `rows` columns of `weights`, whose rows are `stride` apart,
/// to `out`.
///
/// A kernel: each output sums over `x` in order, as libopus's loop over outputs does; looping
/// over `x` outside makes the outputs independent, so the wider build computes several at once.
pub(super) fn gemm_accum(out: &mut [f32], weights: &[i8], rows: usize, stride: usize, x: &[f32]) {
	Isa::detect().run(
		#[inline(always)]
		|| {
			let out = &mut out[..rows];
			for (j, &x) in x.iter().enumerate() {
				for (out, &weight) in out.iter_mut().zip(&weights[j * stride..j * stride + rows]) {
					*out += f32::from(weight) * x;
				}
			}
		},
	);
}

impl Dense {
	/// Evaluate the layer on `input`, writing `neurons` values to `output`.
	pub fn compute(&self, output: &mut [f32], input: &[f32]) {
		let n = self.neurons;
		let output = &mut output[..n];
		for (out, &bias) in output.iter_mut().zip(self.bias) {
			*out = f32::from(bias);
		}
		gemm_accum(output, self.input_weights, n, n, &input[..self.inputs]);
		for out in output.iter_mut() {
			*out *= WEIGHTS_SCALE;
		}
		let activation = if self.sigmoid { sigmoid } else { tansig };
		for out in output.iter_mut() {
			*out = activation(*out);
		}
	}
}

impl Gru {
	/// Advance the `neurons` values of `state` by one step on `input`.
	pub fn compute(&self, state: &mut [f32], input: &[f32]) {
		let n = self.neurons;
		let stride = 3 * n;
		let input = &input[..self.inputs];
		let state = &mut state[..n];
		let gate = |offset: usize, recurrent: &[f32], out: &mut [f32; MAX_NEURONS]| {
			for (out, &bias) in out.iter_mut().zip(&self.bias[offset..offset + n]) {
				*out = f32::from(bias);
			}
			gemm_accum(out, &self.input_weights[offset..], n, stride, input);
			gemm_accum(out, &self.recurrent_weights[offset..], n, stride, recurrent);
		};

		let mut z = [0.0f32; MAX_NEURONS];
		gate(0, state, &mut z);
		for z in &mut z[..n] {
			*z = sigmoid(WEIGHTS_SCALE * *z);
		}

		let mut r = [0.0f32; MAX_NEURONS];
		gate(n, state, &mut r);
		for r in &mut r[..n] {
			*r = sigmoid(WEIGHTS_SCALE * *r);
		}

		let mut tmp = [0.0f32; MAX_NEURONS];
		for ((tmp, &s), &r) in tmp.iter_mut().zip(state.iter()).zip(&r) {
			*tmp = s * r;
		}
		let mut h = [0.0f32; MAX_NEURONS];
		gate(2 * n, &tmp[..n], &mut h);
		for ((s, &z), &h) in state.iter_mut().zip(&z).zip(&h) {
			*s = z * *s + (1.0 - z) * tansig(WEIGHTS_SCALE * h);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::kernels::noise;

	/// The loop over inputs sums each output as libopus's loop over outputs does, bit for bit, on
	/// every instruction set.
	#[test]
	fn gemm_accum_matches_reference() {
		let (rows, stride, cols) = (24, 72, 25);
		let weights: Vec<i8> = noise(stride * cols, 5).iter().map(|v| (v * 127.0) as i8).collect();
		let x = noise(cols, 6);
		let mut expected = noise(rows, 7);
		let mut got = expected.clone();
		for (i, out) in expected.iter_mut().enumerate() {
			for (j, &x) in x.iter().enumerate() {
				*out += f32::from(weights[j * stride + i]) * x;
			}
		}
		let bits = |v: &[f32]| v.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
		let mut scalar = got.clone();
		crate::scalar(|| gemm_accum(&mut scalar, &weights, rows, stride, &x));
		assert_eq!(bits(&scalar), bits(&expected));
		gemm_accum(&mut got, &weights, rows, stride, &x);
		assert_eq!(bits(&got), bits(&expected));
	}
}
