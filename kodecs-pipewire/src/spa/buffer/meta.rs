//! Metadata attached to a streaming buffer.
use crate::spa::sys;
pub use sys::{
	spa_meta_header as MetaHeader, spa_meta_region as MetaVideoCrop, spa_meta_videotransform as MetaVideoTransform,
};

/// A cursor record and its inline image, bounded by the enclosing metadata size.
pub struct MetaCursor<'a> {
	/// Copy of the cursor ID, position, hotspot and bitmap offset.
	pub header: sys::spa_meta_cursor,
	bytes: &'a [u8],
}

impl<'a> MetaCursor<'a> {
	/// Read the cursor header and borrow the metadata, returning `None` for a short header.
	pub fn from_bytes(bytes: &'a [u8]) -> Option<Self> {
		bytes.get(..size_of::<sys::spa_meta_cursor>())?;
		// The header contains only integer fields. SPA permits an unaligned byte slice here.
		let header = unsafe { bytes.as_ptr().cast::<sys::spa_meta_cursor>().read_unaligned() };
		Some(Self { header, bytes })
	}
	/// Borrow the bitmap with its header, or return `None` for absent or out-of-bounds image data.
	/// The slice spans the absolute byte stride times the height, including row padding.
	pub fn bitmap(&self) -> Option<(sys::spa_meta_bitmap, &'a [u8])> {
		let offset = self.header.bitmap_offset as usize;
		if self.header.id == 0 || offset < size_of::<sys::spa_meta_cursor>() {
			return None;
		}
		let bytes = self.bytes.get(offset..)?;
		bytes.get(..size_of::<sys::spa_meta_bitmap>())?;
		// Like the cursor header, this header contains only integers.
		let image = unsafe { bytes.as_ptr().cast::<sys::spa_meta_bitmap>().read_unaligned() };
		let start = image.offset as usize;
		if image.format == 0 || start < size_of::<sys::spa_meta_bitmap>() {
			return None;
		}
		let len = (image.stride.unsigned_abs() as usize).checked_mul(image.size.height as usize)?;
		Some((image, bytes.get(start..)?.get(..len)?))
	}
}

/// Read whole crop rectangles up to SPA's first empty damage region.
pub fn video_damage(bytes: &[u8]) -> impl Iterator<Item = MetaVideoCrop> {
	bytes
		.as_chunks::<{ size_of::<MetaVideoCrop>() }>()
		.0
		.iter()
		.map(|part| {
			// spa_meta_region is an integer-only C record.
			unsafe { part.as_ptr().cast::<MetaVideoCrop>().read_unaligned() }
		})
		.take_while(|r| r.region.size.width != 0 && r.region.size.height != 0)
}
