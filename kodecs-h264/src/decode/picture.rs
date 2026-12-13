//! Decoded pictures: padded planes the decoder reconstructs into and predicts from.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
use super::mc::MAX_DIM;
use super::mc::{PAD, Plane};
use crate::syntax::{Error, MAX_FS, Sps};

/// The most macroblocks across or down a frame any level allows: `Sqrt(MaxFS * 8)` (A.3.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_MBS: usize = 1055;

/// A picture's coded size in macroblocks and its cropping in luma samples, within every
/// level's limits, which every allocation the decoder sizes by a picture goes through.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
	width_mbs: usize,
	height_mbs: usize,
	/// Luma samples cropped from the left, right, top, and bottom.
	crop: [usize; 4],
}

#[cfg(verus_keep_ghost)]
verus! {

impl Format {
	/// What [`Format::new`] checks.
	pub closed spec fn wf(&self) -> bool {
		&&& 1 <= self.width_mbs <= MAX_MBS
		&&& 1 <= self.height_mbs <= MAX_MBS
		&&& self.width_mbs * self.height_mbs <= MAX_FS
		&&& self.crop[0] + self.crop[1] < 16 * self.width_mbs
		&&& self.crop[2] + self.crop[3] < 16 * self.height_mbs
	}
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Format {
	/// The format of `sps`'s pictures. The parser's proofs show every SPS it returns passes
	/// these checks, which keep the bounds from resting on the unverified caller.
	#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok(f) ==> f.wf(),))]
	pub fn new(sps: &Sps) -> Result<Self, Error> {
		let (width_mbs, height_mbs) = (sps.width_mbs as usize, sps.height_mbs as usize);
		if width_mbs == 0 || width_mbs > MAX_MBS || height_mbs == 0 || height_mbs > MAX_MBS {
			return Err(Error::Level);
		}
		proof! {
			assert(width_mbs * height_mbs <= MAX_MBS * MAX_MBS) by (nonlinear_arith)
				requires
					width_mbs <= MAX_MBS,
					height_mbs <= MAX_MBS,
			;
		}
		if width_mbs * height_mbs > MAX_FS as usize {
			return Err(Error::Level);
		}
		let crop = match &sps.crop {
			Some(c) => {
				let (width, height) = (16 * width_mbs as u64, 16 * height_mbs as u64);
				if c.left as u64 + c.right as u64 >= width || c.top as u64 + c.bottom as u64 >= height {
					return Err(Error::Level);
				}
				[c.left as usize, c.right as usize, c.top as usize, c.bottom as usize]
			}
			None => [0; 4],
		};
		Ok(Format {
			width_mbs,
			height_mbs,
			crop,
		})
	}

	/// `PicWidthInMbs`.
	#[cfg_attr(verus_keep_ghost, verus_spec(n => requires self.wf(), ensures 1 <= n <= MAX_MBS,))]
	pub fn width_mbs(&self) -> usize {
		self.width_mbs
	}

	/// `FrameHeightInMbs`.
	#[cfg_attr(verus_keep_ghost, verus_spec(n => requires self.wf(), ensures 1 <= n <= MAX_MBS,))]
	pub fn height_mbs(&self) -> usize {
		self.height_mbs
	}
}

/// A decoded 8-bit 4:2:0 frame.
///
/// Its planes keep the coded size and the padding motion compensation reads; the accessors
/// apply the SPS's cropping.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone)]
pub struct Picture {
	/// Y, Cb, and Cr, padded.
	pub(crate) planes: [Plane; 3],
	/// Luma samples cropped from the left, right, top, and bottom.
	pub(super) crop: [usize; 4],
	/// The tag of the first NAL unit of its access unit.
	pub(crate) tag: u64,
	/// Its macroblocks' motion, for direct prediction in later B pictures.
	pub(crate) motion: Motion,
}

/// The motion of each macroblock of a picture: what the deblocking filter compares, and what
/// direct prediction in a later B picture reads from it as the co-located picture (8.4.1.2.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verifier::external_derive(Debug))]
#[derive(Debug)]
pub struct Motion {
	/// Whether each macroblock is intra predicted.
	pub intra: Vec<bool>,
	/// The list 0 and list 1 motion vector of each 4x4 block, in raster order.
	pub mv: Vec<[[[i16; 2]; 16]; 2]>,
	/// `refIdxL0` and `refIdxL1` of each 8x8 block, -1 where the block doesn't use the list.
	pub ref_idx: Vec<[[i8; 4]; 2]>,
	/// The id of the picture each 8x8 block predicts from through each list, 0 where it doesn't
	/// use the list: the deblocking filter and temporal direct prediction compare pictures
	/// rather than indices.
	pub refs: Vec<[[u64; 4]; 2]>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Motion {
	/// No macroblocks yet.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	pub fn new() -> Self {
		Self {
			intra: Vec::new(),
			mv: Vec::new(),
			ref_idx: Vec::new(),
			refs: Vec::new(),
		}
	}
}

// Verus can't see into the opaque type, so the derived impl, which it can, is written out.
#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Clone for Motion {
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	fn clone(&self) -> Self {
		Self {
			intra: self.intra.clone(),
			mv: self.mv.clone(),
			ref_idx: self.ref_idx.clone(),
			refs: self.refs.clone(),
		}
	}
}

impl Motion {
	/// Sizes every array for `n` macroblocks.
	pub fn reset(&mut self, n: usize) {
		self.intra.clear();
		self.intra.resize(n, false);
		self.mv.clear();
		self.mv.resize(n, [[[0; 2]; 16]; 2]);
		self.ref_idx.clear();
		self.ref_idx.resize(n, [[-1; 4]; 2]);
		self.refs.clear();
		self.refs.resize(n, [[0; 4]; 2]);
	}
}

/// One plane of a [`Picture`], cropped.
#[derive(Debug, Clone, Copy)]
pub struct PlaneRef<'a> {
	/// The rows, `stride` bytes apart, from the first cropped sample; the last row ends after
	/// its `width` samples. The bytes between one row's last sample and the next row's first
	/// are unspecified.
	pub data: &'a [u8],
	/// Bytes from one row to the next.
	pub stride: usize,
	/// Samples in each row.
	pub width: usize,
	/// Rows.
	pub height: usize,
}

impl Picture {
	/// A picture of `format`, tagged `tag`.
	#[cfg_attr(verus_keep_ghost, verus_verify)]
	#[cfg_attr(verus_keep_ghost, verus_spec(requires format.wf(),))]
	pub(crate) fn new(format: &Format, tag: u64) -> Self {
		proof! {
			assert(16 * MAX_MBS == MAX_DIM);
		}
		let (width, height) = (16 * format.width_mbs, 16 * format.height_mbs);
		Self {
			planes: [
				Plane::new(width, height),
				Plane::new(width / 2, height / 2),
				Plane::new(width / 2, height / 2),
			],
			crop: format.crop,
			tag,
			motion: Motion::new(),
		}
	}

	/// A one-macroblock picture tagged `tag`, for tests.
	#[cfg(test)]
	pub(super) fn tiny(tag: u64) -> Self {
		let format = Format {
			width_mbs: 1,
			height_mbs: 1,
			crop: [0; 4],
		};
		Self::new(&format, tag)
	}

	/// Reuses the buffer for a picture of `format` tagged `tag`, if it is that size.
	#[cfg_attr(verus_keep_ghost, verus_verify)]
	#[cfg_attr(verus_keep_ghost, verus_spec(requires format.wf(),))]
	pub(super) fn reuse(mut self, format: &Format, tag: u64) -> Option<Self> {
		if self.planes[0].width != 16 * format.width_mbs || self.planes[0].height != 16 * format.height_mbs {
			return None;
		}
		self.crop = format.crop;
		self.tag = tag;
		Some(self)
	}

	/// The width after cropping, in luma samples.
	pub fn width(&self) -> usize {
		self.planes[0].width - self.crop[0] - self.crop[1]
	}

	/// The height after cropping, in luma samples.
	pub fn height(&self) -> usize {
		self.planes[0].height - self.crop[2] - self.crop[3]
	}

	/// The tag [`Decoder::unit`](super::Decoder::unit) was given with the NAL unit of the
	/// picture's first slice, or for an [`Encoder`](crate::Encoder)'s reconstruction, the
	/// frame's index from 0.
	pub fn tag(&self) -> u64 {
		self.tag
	}

	/// Plane `index`: 0 for Y, 1 for Cb, 2 for Cr.
	///
	/// # Panics
	///
	/// When `index` is over 2.
	pub fn plane(&self, index: usize) -> PlaneRef<'_> {
		let plane = &self.planes[index];
		let shift = usize::from(index > 0);
		let (left, top) = (self.crop[0] >> shift, self.crop[2] >> shift);
		let width = self.width() >> shift;
		let height = self.height() >> shift;
		let start = (top + PAD) * plane.stride + left + PAD;
		let end = start + (height - 1) * plane.stride + width;
		PlaneRef {
			data: &plane.data[start..end],
			stride: plane.stride,
			width,
			height,
		}
	}

	/// Pads every plane by replicating its edges, once the picture is decoded and deblocked, so
	/// later pictures can predict from it.
	pub(crate) fn extend(&mut self) {
		for plane in &mut self.planes {
			plane.extend();
		}
	}
}
