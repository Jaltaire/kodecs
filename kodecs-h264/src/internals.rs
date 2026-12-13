//! The decoder's kernels by name, for this repository's conformance tests and benchmarks: a
//! [`Decoder`] running any kernel set, and a [`Workload`] per kernel. Behind the `internals`
//! feature, which no semver promise covers.

use core::fmt;

use crate::Decoder;
use crate::decode::cabac::{Cat, Engine};
use crate::decode::cavlc::{self, Block};
use crate::decode::deblock::Edge;
use crate::decode::intra::{self, Edges};
use crate::decode::mc::{self, Kernels, PAD, Plane};
pub use crate::decode::mc::{Filter, Set};
use crate::decode::slice::inter;
use crate::decode::transform;
use crate::encode::cavlc as write_cavlc;
use crate::syntax::BitReader;
use crate::syntax::write::BitWriter;

/// Every kernel set, whether or not this CPU runs it.
pub const SETS: [Set; 4] = [Set::Scalar, Set::Portable, Set::Intrinsics, Set::Asm];

/// A decoder that has seen no parameter sets, running `set`, or `None` where this CPU lacks it.
pub fn decoder(set: Set) -> Option<Decoder> {
	Kernels::new(set).map(Decoder::with_kernels)
}

/// A kernel with the input it runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kernel {
	/// `ue(v)` codes through [`BitReader`].
	ExpGolomb,
	/// CAVLC 4x4 residual blocks (9.2).
	Cavlc,
	/// CABAC 4x4 luma residual blocks (9.3).
	Cabac,
	/// Luma quarter-sample interpolation of square blocks `width` wide, by one `set`'s `filter`.
	Luma {
		/// The kernel set.
		set: Set,
		/// The half samples the blocks interpolate.
		filter: Filter,
		/// 4, 8, or 16.
		width: usize,
	},
	/// Bi-prediction's average of square blocks `width` wide, by one `set`.
	Average {
		/// The kernel set.
		set: Set,
		/// 2 (chroma's), 4, 8, or 16.
		width: usize,
	},
	/// Chroma eighth-sample interpolation of square blocks `width` wide.
	Chroma {
		/// 2, 4, or 8.
		width: usize,
	},
	/// The inverse transform added to the prediction, of blocks `size` wide.
	Transform {
		/// 4 or 8.
		size: usize,
	},
	/// The deblocking filter along macroblock edges.
	Deblock {
		/// Chroma's 8-sample edges rather than luma's 16.
		chroma: bool,
		/// Horizontal edges, rather than vertical.
		horizontal: bool,
		/// bS 4, intra edges, rather than 2.
		strong: bool,
	},
	/// Intra prediction of luma blocks `size` wide, 4, 8, or 16, or with 0 of chroma's 8x8,
	/// cycling through the modes.
	Intra {
		/// 4, 8, or 16, or 0 for chroma.
		size: usize,
	},
	/// Replicating a 1920x1088 plane's edges into its padding.
	Extend,
}

/// Blocks each block kernel runs a call: an 8x8 grid of them.
const BLOCKS: usize = 64;
/// Codes, or residual blocks, each entropy kernel decodes a call.
const CODES: usize = 1024;
/// The extended plane's size.
const EXTEND: (usize, usize) = (1920, 1088);

impl Kernel {
	/// Every kernel, at every set this CPU runs.
	pub fn all() -> Vec<Kernel> {
		let mut all = vec![Kernel::ExpGolomb, Kernel::Cavlc, Kernel::Cabac];
		for set in SETS.into_iter().filter(|&set| Kernels::new(set).is_some()) {
			// The SIMD sets are 16 wide, running the portable kernels on narrower blocks.
			let widths: &[usize] = match set {
				Set::Scalar | Set::Portable => &[16, 8, 4],
				Set::Intrinsics | Set::Asm => &[16],
			};
			for &width in widths {
				for filter in [Filter::H, Filter::V, Filter::Hv] {
					all.push(Kernel::Luma { set, filter, width });
				}
				all.push(Kernel::Average { set, width });
			}
			// Chroma bi-prediction's 2-wide blocks.
			if matches!(set, Set::Scalar | Set::Portable) {
				all.push(Kernel::Average { set, width: 2 });
			}
		}
		all.extend([8, 4, 2].map(|width| Kernel::Chroma { width }));
		all.extend([4, 8].map(|size| Kernel::Transform { size }));
		for chroma in [false, true] {
			for horizontal in [false, true] {
				for strong in [false, true] {
					all.push(Kernel::Deblock {
						chroma,
						horizontal,
						strong,
					});
				}
			}
		}
		all.extend([4, 8, 16, 0].map(|size| Kernel::Intra { size }));
		all.push(Kernel::Extend);
		all
	}

	/// What a call processes: codes or blocks for the entropy decoders, and samples for the rest.
	pub fn items(self) -> u64 {
		let samples = match self {
			Kernel::ExpGolomb | Kernel::Cavlc | Kernel::Cabac => return CODES as u64,
			Kernel::Luma { width, .. } | Kernel::Average { width, .. } | Kernel::Chroma { width } => {
				BLOCKS * width * width
			}
			Kernel::Transform { size } => BLOCKS * size * size,
			// Chroma filters p1 to q1 across its 8 lines, and luma p3 to q3 across its 16.
			Kernel::Deblock { chroma, .. } => BLOCKS * if chroma { 8 * 4 } else { 16 * 8 },
			Kernel::Intra { size } => BLOCKS * if size == 0 { 64 } else { size * size },
			Kernel::Extend => (EXTEND.0 + 2 * PAD) * (EXTEND.1 + 2 * PAD) - EXTEND.0 * EXTEND.1,
		};
		samples as u64
	}
}

impl fmt::Display for Kernel {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let set = |set: &Set| match set {
			Set::Scalar => "scalar",
			Set::Portable => "portable",
			Set::Intrinsics => "intrinsics",
			Set::Asm => "asm",
		};
		match self {
			Kernel::ExpGolomb => write!(f, "exp_golomb"),
			Kernel::Cavlc => write!(f, "cavlc"),
			Kernel::Cabac => write!(f, "cabac"),
			Kernel::Luma { set: s, filter, width } => {
				let filter = match filter {
					Filter::Copy => "copy",
					Filter::H => "h",
					Filter::V => "v",
					Filter::Hv => "hv",
				};
				write!(f, "luma/{}/{filter}/{width}", set(s))
			}
			Kernel::Average { set: s, width } => write!(f, "average/{}/{width}", set(s)),
			Kernel::Chroma { width } => write!(f, "chroma/{width}"),
			Kernel::Transform { size } => write!(f, "transform/{size}x{size}"),
			Kernel::Deblock {
				chroma,
				horizontal,
				strong,
			} => write!(
				f,
				"deblock/{}/{}/bs{}",
				if *chroma { "chroma" } else { "luma" },
				if *horizontal { "horizontal" } else { "vertical" },
				if *strong { 4 } else { 2 }
			),
			Kernel::Intra { size: 0 } => write!(f, "intra/chroma"),
			Kernel::Intra { size } => write!(f, "intra/{size}x{size}"),
			Kernel::Extend => write!(f, "extend"),
		}
	}
}

/// A kernel's input, built once, and the state [`run`](Self::run) leaves behind.
#[derive(Debug)]
pub struct Workload {
	kernel: Kernel,
	kernels: Kernels,
	/// The input the kernel reads, and [`reset`](Self::reset) restores.
	input: Plane,
	/// The samples the kernel writes over, where it writes in place.
	plane: Plane,
	/// A bitstream, or the second operand of the average.
	bytes: Vec<u8>,
	/// Each entropy-coded block's nC, or each transform block's coefficients.
	values: Vec<i32>,
	/// Where block kernels write when not in place, 16 samples a row.
	scratch: [u8; 256],
}

/// The 8x8 grid of block origins, `step` apart from (`PAD`, `PAD`) into the picture.
fn grid(step: usize) -> impl Iterator<Item = (usize, usize)> {
	(0..BLOCKS).map(move |i| (16 + step * (i % 8), 16 + step * (i / 8)))
}

/// A xorshift generator, so each workload's input is the same on every run.
struct Rng(u64);

impl Rng {
	fn next(&mut self) -> u64 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 7;
		self.0 ^= self.0 << 17;
		self.0
	}

	fn below(&mut self, n: u64) -> u64 {
		self.next() % n
	}

	/// A plane of samples around 128, `spread` apart at most, so deblocking filters most edges.
	fn plane(&mut self, width: usize, height: usize, spread: u64) -> Plane {
		let mut plane = Plane::new(width, height);
		for v in &mut plane.data {
			*v = (128 + self.below(spread) - spread / 2) as u8;
		}
		plane
	}
}

impl Workload {
	/// `kernel`'s input, or `None` where this CPU lacks its kernel set.
	pub fn new(kernel: Kernel) -> Option<Self> {
		let set = match kernel {
			Kernel::Luma { set, .. } | Kernel::Average { set, .. } => set,
			_ => Set::Portable,
		};
		let kernels = Kernels::new(set)?;
		let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
		let mut bytes = Vec::new();
		let mut values = Vec::new();
		let mut input = rng.plane(144, 144, 256);
		match kernel {
			Kernel::ExpGolomb => {
				let mut w = BitWriter::default();
				for _ in 0..CODES {
					// Mostly short codes, as headers and motion vectors are.
					let bits = rng.below(9) as u32;
					w.ue(rng.below(1 << bits) as u32).expect("a small code");
				}
				bytes = w.trailing();
			}
			Kernel::Cavlc => {
				let mut w = BitWriter::default();
				for _ in 0..CODES {
					let nc = [0, 2, 5, 9][rng.below(4) as usize];
					let mut coeff = [0i32; 16];
					// Low frequencies first and mostly ones, as quantized residuals are.
					for c in coeff.iter_mut().take(rng.below(17) as usize) {
						let level = if rng.below(4) == 0 { 1 + rng.below(20) } else { 1 } as i32;
						*c = if rng.below(2) == 0 { level } else { -level };
					}
					write_cavlc::residual_block(&mut w, nc, Block::Full, &coeff).expect("a small level");
					values.push(nc);
				}
				bytes = w.trailing();
			}
			Kernel::Cabac => {
				// Any bytes decode: the arithmetic decoder reads whatever it is given.
				bytes = (0..64 * CODES).map(|_| rng.next() as u8).collect();
			}
			Kernel::Transform { size } => {
				values = (0..BLOCKS * size * size).map(|_| rng.below(512) as i32 - 256).collect();
			}
			Kernel::Average { .. } => bytes = (0..256).map(|_| rng.next() as u8).collect(),
			Kernel::Deblock { .. } => input = rng.plane(144, 144, 12),
			Kernel::Extend => input = rng.plane(EXTEND.0, EXTEND.1, 256),
			Kernel::Luma { .. } | Kernel::Chroma { .. } | Kernel::Intra { .. } => {}
		}
		let mut workload = Self {
			kernel,
			kernels,
			plane: input.clone(),
			input,
			bytes,
			values,
			scratch: [0; 256],
		};
		// Fail here, not in the measurement, on an input the kernel refuses.
		workload.run();
		workload.reset();
		Some(workload)
	}

	/// Restores what [`run`](Self::run) wrote in place.
	pub fn reset(&mut self) {
		self.plane.data.copy_from_slice(&self.input.data);
	}

	/// Runs the kernel over its input, returning a checksum of what it decoded or wrote.
	///
	/// # Panics
	///
	/// When the kernel refuses the input [`new`](Self::new) built.
	pub fn run(&mut self) -> u64 {
		let stride = self.plane.stride;
		let at = |(x, y): (usize, usize)| (y + PAD) * stride + x + PAD;
		match self.kernel {
			Kernel::ExpGolomb => {
				let mut r = BitReader::new(&self.bytes).expect("a short stream");
				(0..CODES).map(|_| u64::from(r.read_ue().expect("a code"))).sum()
			}
			Kernel::Cavlc => {
				let mut r = BitReader::new(&self.bytes).expect("a short stream");
				let mut sum = 0;
				for &nc in &self.values {
					let mut coeff = [0; 16];
					sum +=
						u64::from(cavlc::residual_block(&mut r, nc, Block::Full, false, &mut coeff).expect("a block"));
				}
				sum
			}
			Kernel::Cabac => {
				let mut e = Engine::new(&self.bytes, 0, 0, 26, false).expect("an engine");
				let mut sum = 0;
				for i in 0..CODES {
					let mut coeff = [0; 16];
					sum += u64::from(e.residual(Cat::Luma, i % 3, &mut coeff).expect("a block"));
				}
				sum
			}
			Kernel::Luma { filter, width, .. } => {
				let mut sum = 0;
				for block in grid(16) {
					// The footprint's top-left, two rows above and two columns left of the block.
					let origin = at(block) - 2 * stride - 2;
					mc::filter(
						&self.kernels,
						filter,
						&mut self.scratch,
						16,
						&self.input.data,
						origin,
						stride,
						width,
						width,
					);
					sum += u64::from(self.scratch[0]);
				}
				sum
			}
			Kernel::Average { width, .. } => {
				let mut sum = 0;
				for block in grid(16) {
					let a = &self.input.data[at(block)..][..256];
					mc::blend(&self.kernels, &mut self.scratch, 16, a, &self.bytes, width, width);
					sum += u64::from(self.scratch[0]);
				}
				sum
			}
			Kernel::Chroma { width } => {
				let mut sum = 0;
				for (i, (x, y)) in grid(8).enumerate() {
					let mv = [(i % 8) as i32 + 1, (i / 8) as i32 + 1];
					inter::chroma_padded(&mut self.scratch, 16, &self.input, x, y, width, width, mv);
					sum += u64::from(self.scratch[0]);
				}
				sum
			}
			Kernel::Transform { size } => {
				for (i, block) in grid(size).enumerate() {
					let d = &self.values[i * size * size..][..size * size];
					let dst = &mut self.plane.data[at(block)..];
					match size {
						4 => transform::add4x4(d.try_into().expect("16"), dst, stride),
						_ => transform::add8x8(d.try_into().expect("64"), dst, stride),
					}
				}
				u64::from(self.plane.data[at((16, 16))])
			}
			Kernel::Deblock {
				chroma,
				horizontal,
				strong,
			} => {
				let edge = Edge::new(if strong { [4; 4] } else { [2; 4] }, 40, 40);
				for block in grid(16) {
					if chroma {
						edge.filter::<8, true>(&mut self.plane.data, at(block), stride, horizontal);
					} else {
						edge.filter::<16, false>(&mut self.plane.data, at(block), stride, horizontal);
					}
				}
				u64::from(self.plane.data[at((16, 16))])
			}
			Kernel::Intra { size } => {
				let edges = Edges {
					left: true,
					top: true,
					top_left: true,
					top_right: true,
				};
				let step = if size == 0 { 8 } else { size };
				for (i, (x, y)) in grid(step).enumerate() {
					let plane = &mut self.plane;
					match size {
						4 => intra::pred4x4(plane, x, y, (i % 9) as u8, edges),
						8 => intra::pred8x8(plane, x, y, (i % 9) as u8, edges),
						16 => intra::pred16x16(plane, x, y, (i % 4) as u8, edges),
						_ => intra::pred_chroma(plane, x, y, (i % 4) as u8, edges),
					}
					.expect("every neighbour is available");
				}
				u64::from(self.plane.data[at((16, 16))])
			}
			Kernel::Extend => {
				self.plane.extend();
				u64::from(self.plane.data[0])
			}
		}
	}
}
