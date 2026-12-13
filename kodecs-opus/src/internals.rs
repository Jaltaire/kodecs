//! The codec's kernels by name, for this repository's benchmarks: a [`Workload`] per
//! [`Kernel`]. Behind the `internals` feature, which no semver promise covers.

use std::fmt;

use crate::kernels::Isa;
use crate::safe::{celt_internals as celt, encoder_internals as encoder, silk_internals as silk};

/// A kernel with the input it runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kernel {
	/// CELT's forward MDCT of a 20 ms frame.
	MdctForward,
	/// CELT's inverse MDCT of a 20 ms frame, with its overlap-add.
	MdctBackward,
	/// The complex FFT inside that MDCT.
	Fft,
	/// CELT's pitch prefilter comb over a 20 ms frame, cross-fading two periods.
	CombFilter,
	/// CELT's coarse pitch correlation on a 20 ms frame, on the baseline or with `simd`.
	PitchXcorr {
		/// The widest instruction set the CPU has that kernels use, rather than the baseline.
		simd: bool,
	},
	/// CELT's PVQ search of bands from 4 to 176 bins.
	PvqSearch {
		/// The widest instruction set the CPU has that kernels use, rather than the baseline.
		simd: bool,
	},
	/// SILK's delayed-decision noise shaping quantizer on a 20 ms wideband frame.
	NsqDelDec {
		/// The widest instruction set the CPU has that kernels use, rather than the baseline.
		simd: bool,
	},
	/// SILK's encoder resampler from 48 to 16 kHz over a 20 ms frame.
	Resampler,
	/// One gate's product in the tonality analysis's GRU.
	GemmAccum {
		/// The widest instruction set the CPU has that kernels use, rather than the baseline.
		simd: bool,
	},
}

impl Kernel {
	/// Every kernel: those that dispatch on the baseline and, where this CPU has wider SIMD
	/// than its target's baseline, with it.
	pub fn all() -> Vec<Self> {
		let mut sets = vec![false];
		if Isa::detect() != Isa::BASELINE {
			sets.push(true);
		}
		let mut all = vec![Self::MdctForward, Self::MdctBackward, Self::Fft, Self::CombFilter];
		for &simd in &sets {
			all.extend([
				Self::PitchXcorr { simd },
				Self::PvqSearch { simd },
				Self::NsqDelDec { simd },
				Self::GemmAccum { simd },
			]);
		}
		all.push(Self::Resampler);
		all
	}

	/// What a call processes: output coefficients or samples, input samples for the
	/// resampler, lags for the correlation, bins for the PVQ search, and multiply-adds for the
	/// product.
	pub fn items(self) -> u64 {
		let items = match self {
			Self::MdctForward | Self::MdctBackward => celt::MDCT,
			Self::Fft => celt::FFT,
			Self::CombFilter => celt::COMB,
			Self::PitchXcorr { .. } => celt::XCORR.1,
			Self::PvqSearch { .. } => celt::PVQ.iter().map(|&(n, _)| n).sum(),
			Self::NsqDelDec { .. } => silk::NSQ,
			Self::Resampler => silk::RESAMPLE,
			Self::GemmAccum { .. } => encoder::GEMM,
		};
		items as u64
	}

	/// Whether it runs with the CPU's widest SIMD that kernels use.
	fn simd(self) -> bool {
		match self {
			Self::PitchXcorr { simd }
			| Self::PvqSearch { simd }
			| Self::NsqDelDec { simd }
			| Self::GemmAccum { simd } => simd,
			Self::MdctForward | Self::MdctBackward | Self::Fft | Self::CombFilter | Self::Resampler => false,
		}
	}
}

impl fmt::Display for Kernel {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let name = match self {
			Self::MdctForward => "mdct/forward",
			Self::MdctBackward => "mdct/backward",
			Self::Fft => "fft",
			Self::CombFilter => "comb_filter",
			Self::PitchXcorr { .. } => "pitch_xcorr",
			Self::PvqSearch { .. } => "pvq_search",
			Self::NsqDelDec { .. } => "nsq_del_dec",
			Self::Resampler => "resampler",
			Self::GemmAccum { .. } => "gemm_accum",
		};
		f.write_str(name)?;
		match self {
			Self::PitchXcorr { simd }
			| Self::PvqSearch { simd }
			| Self::NsqDelDec { simd }
			| Self::GemmAccum { simd } => {
				let isa = if *simd { Isa::detect() } else { Isa::BASELINE };
				write!(f, "/{}", isa.name())
			}
			_ => Ok(()),
		}
	}
}

/// A kernel's input, built once, and its output, which each [`run`](Self::run) overwrites.
pub struct Workload {
	simd: bool,
	run: Box<dyn FnMut() -> u64>,
}

impl Workload {
	/// `kernel`'s input, with the instruction set it runs on chosen.
	pub fn new(kernel: Kernel) -> Self {
		let simd = kernel.simd();
		let build = || match kernel {
			Kernel::MdctForward => celt::mdct_forward(),
			Kernel::MdctBackward => celt::mdct_backward(),
			Kernel::Fft => celt::fft_forward(),
			Kernel::CombFilter => celt::comb(),
			Kernel::PitchXcorr { .. } => celt::xcorr(),
			Kernel::PvqSearch { .. } => celt::pvq(),
			Kernel::NsqDelDec { .. } => silk::nsq_del_dec(),
			Kernel::Resampler => silk::resample(),
			Kernel::GemmAccum { .. } => encoder::gemm(),
		};
		// Built on its instruction set too, as the quantizer picks its own when made.
		let run = if simd { build() } else { crate::scalar(build) };
		Self { simd, run }
	}

	/// Run the kernel once, returning a value that depends on its output.
	pub fn run(&mut self) -> u64 {
		if self.simd {
			(self.run)()
		} else {
			crate::scalar(&mut self.run)
		}
	}
}

impl fmt::Debug for Workload {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Workload")
			.field("simd", &self.simd)
			.finish_non_exhaustive()
	}
}
