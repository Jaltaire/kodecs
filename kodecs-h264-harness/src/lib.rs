#![warn(missing_docs)]

//! Checks H.264 decoders against the ITU-T H.264.1 conformance streams, and H.264 encoders
//! against their own reconstruction.
//!
//! Every decoder sits behind [`Decoder`], kodecs-h264's own as [`kodecs::Kodecs`].
//! [`conformance`] decodes each conformance stream and fails on the first picture that differs
//! from the stream's reference output. [`clip`] reads the streams the benchmarks decode, real
//! camera and screen captures among them.
//!
//! Every encoder sits behind [`Encoder`]. [`source`] reads the raw captures they take,
//! [`encode`] checks that each decoder decodes their streams to the encoder's reconstruction, and
//! [`metrics`] measures their quality and BD-rate. The reference decoders (OpenH264 and FFmpeg),
//! the reference encoders (x264 and OpenH264), VMAF, the differential fuzz body, and the
//! benchmarks live in `kodecs-h264-reference`. The Linux merge queue lints that crate and
//! the Nightly runs its tests.

pub mod clip;
pub mod conformance;
pub mod encode;
mod error;
mod inputs;
pub mod kodecs;
pub mod metrics;
mod scope;
pub mod source;
mod split;

pub use encode::Encoder;
pub use error::{Error, Result};
pub use scope::in_scope;
pub use split::{AccessUnit, AccessUnits, access_units};

/// A stream under kodecs-h264's `tests/data`.
#[cfg(test)]
fn fixture(name: &str) -> Vec<u8> {
	std::fs::read(format!(
		"{}/../kodecs-h264/tests/data/{name}",
		std::env::var("CARGO_MANIFEST_DIR").unwrap()
	))
	.unwrap()
}

/// An H.264 decoder fed one access unit at a time.
///
/// The calls follow FFmpeg's send and receive model, which every decoder can follow: after
/// each [`send`](Self::send), [`receive`](Self::receive) until it returns `None`; after
/// [`flush`](Self::flush), receive the pictures the decoder still held.
pub trait Decoder {
	/// Decodes one Annex B access unit, tagging its picture with `id`.
	fn send(&mut self, au: &[u8], id: u64) -> Result<()>;

	/// Ends the stream, so the decoder releases every picture it holds.
	fn flush(&mut self) -> Result<()>;

	/// The next picture in output order, if one is ready.
	fn receive(&mut self) -> Result<Option<Picture<'_>>>;
}

/// A decoded 8-bit 4:2:0 picture, cropped, borrowed from the decoder that output it.
#[derive(Debug)]
pub struct Picture<'a> {
	/// The `id` [`Decoder::send`] was given with this picture's access unit.
	pub id: u64,
	/// Luma width in pixels.
	pub width: usize,
	/// Luma height in pixels.
	pub height: usize,
	/// Y, Cb, and Cr.
	pub planes: [Plane<'a>; 3],
}

/// One plane of a [`Picture`].
#[derive(Debug, Clone, Copy)]
pub struct Plane<'a> {
	/// The rows, `stride` bytes apart; the last may end right after its pixels.
	pub data: &'a [u8],
	/// Bytes from one row to the next.
	pub stride: usize,
}

impl Picture<'_> {
	/// Plane `index`'s width and height in samples.
	pub fn size(&self, index: usize) -> (usize, usize) {
		match index {
			0 => (self.width, self.height),
			_ => (self.width.div_ceil(2), self.height.div_ceil(2)),
		}
	}

	/// Plane `index`'s rows, each trimmed to its samples.
	///
	/// # Panics
	///
	/// When the plane holds fewer bytes than its size and stride imply, which is a bug in the
	/// [`Decoder`] that output it.
	pub fn rows(&self, index: usize) -> impl Iterator<Item = &[u8]> {
		let (width, height) = self.size(index);
		let plane = self.planes[index];
		(0..height).map(move |row| &plane.data[row * plane.stride..][..width])
	}

	/// Appends the picture as planar I420, the layout of a conformance stream's reference output.
	pub fn write_i420(&self, out: &mut Vec<u8>) {
		for index in 0..3 {
			for row in self.rows(index) {
				out.extend_from_slice(row);
			}
		}
	}

	/// Bytes [`write_i420`](Self::write_i420) appends.
	pub fn i420_len(&self) -> usize {
		(0..3).map(|index| self.size(index)).map(|(w, h)| w * h).sum()
	}
}
