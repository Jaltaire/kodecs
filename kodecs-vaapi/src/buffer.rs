// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Wrappers and helpers around `VABuffer`s.

#![expect(
	clippy::too_many_arguments,
	reason = "each constructor takes one argument per field of the libva struct it fills"
)]

macro_rules! va_bitfield_wrapper {
	(
		$(#[$meta:meta])*
		pub struct $name:ident($outer:ident, $field:ident: $inner:ident $(, trailing: $trailing:expr)? $(, padding: $pad:ident)?);
		$(#[$new_meta:meta])*
		fields: [$($arg:ident: $ty:ty),* $(,)?]
	) => {
		$(#[$meta])*
		pub struct $name(bindings::$outer);

		impl $name {
			$(#[$new_meta])*
			pub fn new($($arg: $ty),*) -> Self {
				let _bitfield_1 = bindings::$inner::new_bitfield_1(
					$($arg,)*
					$($trailing,)?
				);
				Self(bindings::$outer {
					$field: bindings::$inner {
						_bitfield_align_1: Default::default(),
						_bitfield_1,
						$($pad: Default::default(),)?
					},
				})
			}
		}
	};
}

mod enc_misc;
mod h264;
mod hevc;
mod proc_pipeline;

pub use enc_misc::*;
pub use h264::*;
pub use hevc::*;
pub use proc_pipeline::*;

use std::rc::Rc;

use tracing::error;

use crate::bindings;
use crate::ffi_int;
use crate::va_check;
use crate::Context;
use crate::VaError;

/// Wrapper type representing a buffer created with `vaCreateBuffer`.
pub struct Buffer {
	context: Rc<Context>,
	id: bindings::VABufferID,
}

impl Buffer {
	/// Creates a new buffer by wrapping a `vaCreateBuffer` call. This is just a helper for
	/// [`Context::create_buffer`].
	pub(crate) fn new(context: Rc<Context>, mut type_: BufferType) -> Result<Self, VaError> {
		let mut buffer_id = 0;
		let kind = type_.inner();

		// Each parameter struct is borrowed once, so the pointer libva reads comes from the
		// last borrow taken. H.264 sends all its slice parameters as one array.
		let (ptr, size, nb_elements): (*mut std::ffi::c_void, usize, usize) = match &mut type_ {
			BufferType::PictureParameter(PictureParameter::H264(wrapper)) => one(wrapper.inner_mut()),
			BufferType::PictureParameter(PictureParameter::Hevc(wrapper)) => one(wrapper.inner_mut()),
			BufferType::SliceParameter(SliceParameter::H264(wrapper)) => {
				let params = wrapper.inner_mut();
				(
					params.as_mut_ptr().cast(),
					std::mem::size_of::<bindings::VASliceParameterBufferH264>(),
					params.len(),
				)
			}
			BufferType::SliceParameter(SliceParameter::Hevc(wrapper)) => one(wrapper.inner_mut()),
			BufferType::IQMatrix(IQMatrix::H264(wrapper)) => one(wrapper.inner_mut()),
			BufferType::IQMatrix(IQMatrix::Hevc(wrapper)) => one(wrapper.inner_mut()),
			BufferType::SliceData(data) => (data.as_mut_ptr().cast(), data.len(), 1),
			BufferType::EncSequenceParameter(EncSequenceParameter::H264(wrapper)) => one(wrapper.inner_mut()),
			BufferType::EncSequenceParameter(EncSequenceParameter::Hevc(wrapper)) => one(wrapper.inner_mut()),
			BufferType::EncPictureParameter(EncPictureParameter::H264(wrapper)) => one(wrapper.inner_mut()),
			BufferType::EncPictureParameter(EncPictureParameter::Hevc(wrapper)) => one(wrapper.inner_mut()),
			BufferType::EncSliceParameter(EncSliceParameter::H264(wrapper)) => one(wrapper.inner_mut()),
			BufferType::EncSliceParameter(EncSliceParameter::Hevc(wrapper)) => one(wrapper.inner_mut()),
			BufferType::EncCodedBuffer(size) => (std::ptr::null_mut(), *size, 1),
			BufferType::EncMiscParameter(EncMiscParameter::FrameRate(wrapper)) => one(wrapper.inner_mut()),
			BufferType::EncMiscParameter(EncMiscParameter::RateControl(wrapper)) => one(wrapper.inner_mut()),
			BufferType::EncMiscParameter(EncMiscParameter::Hrd(wrapper)) => one(wrapper.inner_mut()),
			BufferType::ProcPipelineParameter(wrapper) => one(wrapper.inner_mut()),
			BufferType::EncPackedHeaderParameter(wrapper) => one(wrapper.inner_mut()),
			BufferType::EncPackedHeaderData(data) => (data.as_mut_ptr().cast(), data.len(), 1),
		};

		let display = context.display();
		// Safe because `context` is a valid `VAContext` of `display`, and `ptr` is null (for a
		// coded buffer, which libva allocates) or `nb_elements` elements of `size` bytes owned
		// by `type_`, which outlives the call. libva copies them before returning.
		va_check(unsafe {
			display.api().vaCreateBuffer(
				display.handle(),
				context.id(),
				kind,
				ffi_int(size)?,
				ffi_int(nb_elements)?,
				ptr,
				&mut buffer_id,
			)
		})?;

		Ok(Self { context, id: buffer_id })
	}

	/// Convenience function to return a `VABufferID` vector from a slice of `Buffer`s in order to
	/// easily interface with the C API where a buffer array might be needed.
	pub fn as_id_vec(buffers: &[Self]) -> Vec<bindings::VABufferID> {
		buffers.iter().map(|buffer| buffer.id).collect()
	}
}

impl Drop for Buffer {
	fn drop(&mut self) {
		// Safe because `self` represents a valid buffer, created with
		// vaCreateBuffers.
		let status = va_check(unsafe {
			self.context
				.display()
				.api()
				.vaDestroyBuffer(self.context.display().handle(), self.id)
		});

		if let Err(e) = status {
			error!("vaDestroyBuffer failed: {e}");
		}
	}
}

/// Returns one parameter struct as the pointer, size, and element count `vaCreateBuffer` takes.
fn one<T>(params: &mut T) -> (*mut std::ffi::c_void, usize, usize) {
	(std::ptr::from_mut(params).cast(), std::mem::size_of::<T>(), 1)
}

/// Abstraction over `VABufferType`s.
pub enum BufferType {
	/// Abstraction over `VAPictureParameterBufferType`. Needed for H264, HEVC.
	PictureParameter(PictureParameter),
	/// Abstraction over `VASliceParameterBufferType`. Needed for H264, HEVC.
	SliceParameter(SliceParameter),
	/// Abstraction over `VAIQMatrixBufferType`. Needed for H264, HEVC.
	IQMatrix(IQMatrix),
	/// Abstraction over `VASliceDataBufferType`. Needed for H264, HEVC.
	SliceData(Vec<u8>),
	/// Abstraction over `VAEncSequenceParameterBufferType`. Needed for H264, HEVC.
	EncSequenceParameter(EncSequenceParameter),
	/// Abstraction over `VAEncPictureParameterBufferType`. Needed for H264, HEVC.
	EncPictureParameter(EncPictureParameter),
	/// Abstraction over `VAEncSliceParameterBufferType`. Needed for H264, HEVC.
	EncSliceParameter(EncSliceParameter),
	/// Abstraction over `VAEncCodedBufferType`. Needed for H264, HEVC.
	EncCodedBuffer(usize),
	/// Abstraction over `VAEncMiscParameterBuffer`.
	EncMiscParameter(EncMiscParameter),
	/// Abstraction over `VAProcPipelineParameterBuffer`.
	ProcPipelineParameter(proc_pipeline::ProcPipelineParameterBuffer),
	/// Abstraction over `VAEncPackedHeaderParameterBufferType`.
	EncPackedHeaderParameter(EncPackedHeaderParameter),
	/// Abstraction over `VAEncPackedHeaderDataBufferType`.
	EncPackedHeaderData(Vec<u8>),
}

impl BufferType {
	/// Returns the inner FFI buffer type.
	pub(crate) fn inner(&self) -> bindings::VABufferType::Type {
		match self {
			BufferType::PictureParameter(_) => bindings::VABufferType::VAPictureParameterBufferType,
			BufferType::SliceParameter(_) => bindings::VABufferType::VASliceParameterBufferType,
			BufferType::IQMatrix(_) => bindings::VABufferType::VAIQMatrixBufferType,
			BufferType::SliceData { .. } => bindings::VABufferType::VASliceDataBufferType,

			BufferType::EncSequenceParameter(_) => bindings::VABufferType::VAEncSequenceParameterBufferType,

			BufferType::EncPictureParameter(_) => bindings::VABufferType::VAEncPictureParameterBufferType,

			BufferType::EncSliceParameter(_) => bindings::VABufferType::VAEncSliceParameterBufferType,

			BufferType::EncCodedBuffer(_) => bindings::VABufferType::VAEncCodedBufferType,

			BufferType::EncMiscParameter(_) => bindings::VABufferType::VAEncMiscParameterBufferType,

			BufferType::ProcPipelineParameter(_) => bindings::VABufferType::VAProcPipelineParameterBufferType,

			BufferType::EncPackedHeaderParameter(_) => bindings::VABufferType::VAEncPackedHeaderParameterBufferType,

			BufferType::EncPackedHeaderData(_) => bindings::VABufferType::VAEncPackedHeaderDataBufferType,
		}
	}
}

/// Abstraction over the `PictureParameterBuffer` types we support.
pub enum PictureParameter {
	/// Wrapper over VAPictureParameterBufferH264.
	H264(h264::PictureParameterBufferH264),
	/// Wrapper over VAPictureParameterBufferHEVC
	Hevc(hevc::PictureParameterBufferHEVC),
}

/// Abstraction over the `SliceParameterBuffer` types we support
pub enum SliceParameter {
	/// Wrapper over VASliceParameterBufferH264
	H264(h264::SliceParameterBufferH264),
	/// Wrapper over VASliceParameterBufferHEVC
	Hevc(hevc::SliceParameterBufferHEVC),
}

/// Abstraction over the `IQMatrixBuffer` types we support.
pub enum IQMatrix {
	/// Abstraction over `VAIQMatrixBufferH264`
	H264(h264::IQMatrixBufferH264),
	/// Abstraction over `VAIQMatrixBufferHEVC`
	Hevc(hevc::IQMatrixBufferHEVC),
}

/// Abstraction over the `EncSequenceParameter` types we support.
pub enum EncSequenceParameter {
	/// Abstraction over `VAEncSequenceParameterBufferH264`
	H264(h264::EncSequenceParameterBufferH264),
	/// Abstraction over `VAEncSequenceParameterBufferHEVC`
	Hevc(hevc::EncSequenceParameterBufferHEVC),
}

/// Abstraction over the `EncPictureParameter` types we support.
pub enum EncPictureParameter {
	/// Abstraction over `VAEncPictureParameterBufferH264`
	H264(h264::EncPictureParameterBufferH264),
	/// Abstraction over `VAEncPictureParameterBufferHEVC`
	Hevc(hevc::EncPictureParameterBufferHEVC),
}

/// Abstraction over the `EncSliceParameter` types we support.
pub enum EncSliceParameter {
	/// Abstraction over `VAEncSliceParameterBufferH264`
	H264(h264::EncSliceParameterBufferH264),
	/// Abstraction over `VAEncSliceParameterBufferHEVC`
	Hevc(hevc::EncSliceParameterBufferHEVC),
}

/// Wrapper type representing a buffer created with `vaCreateBuffer` with VAEncCodedBufferType.
pub struct EncCodedBuffer(Buffer);

impl EncCodedBuffer {
	pub(crate) fn new(context: Rc<Context>, size: usize) -> Result<Self, VaError> {
		Ok(Self(Buffer::new(context, BufferType::EncCodedBuffer(size))?))
	}

	/// Convenience function to return buffer's `VABufferID`.
	pub fn id(&self) -> bindings::VABufferID {
		self.0.id
	}
}

/// One segment of a mapped coded buffer, borrowed from its [`MappedCodedBuffer`].
pub struct MappedCodedSegment<'s> {
	pub status: u32,
	pub buf: &'s [u8],
}

/// A `VAEncCodedBufferType` buffer mapped into our address space, unmapped on drop.
///
/// Borrows its buffer exclusively, so the buffer cannot be mapped twice at once, and lends
/// segments only for as long as it is borrowed itself, so none outlives the unmap.
pub struct MappedCodedBuffer<'p> {
	/// Each segment's status and bytes, valid while the buffer stays mapped.
	segments: Vec<(u32, *const u8, usize)>,
	buffer: &'p mut EncCodedBuffer,
}

impl<'p> MappedCodedBuffer<'p> {
	/// Map a 'VAEncCodedBufferType' buffer.
	pub fn new(buffer: &'p mut EncCodedBuffer) -> Result<Self, VaError> {
		let mut addr = std::ptr::null_mut();
		let display = buffer.0.context.display();
		// Safe because `buffer` is a valid coded buffer of `display`, and the exclusive borrow
		// means no other mapping of it is live.
		va_check(unsafe { display.api().vaMapBuffer(display.handle(), buffer.id(), &mut addr) })?;
		// From here on, drop unmaps the buffer, an early return included.
		let mut mapped = Self {
			segments: Vec::new(),
			buffer,
		};

		while !addr.is_null() {
			// Safe since a non-null `addr` is a segment libva mapped, valid while the buffer stays mapped.
			let segment: &bindings::VACodedBufferSegment = unsafe { &*(addr as *const bindings::VACodedBufferSegment) };

			// Lossless: the crate builds only for Linux, whose `usize` holds any `u32`.
			let size = segment.size as usize;
			if size != 0 && segment.buf.is_null() {
				return Err(VaError::status(bindings::VA_STATUS_ERROR_INVALID_BUFFER));
			}
			mapped.segments.push((segment.status, segment.buf as *const u8, size));

			addr = segment.next;
		}

		Ok(mapped)
	}

	/// Returns the iterator over segments
	pub fn iter(&self) -> impl Iterator<Item = MappedCodedSegment<'_>> {
		self.segments.iter().map(|&(status, data, size)| MappedCodedSegment {
			status,
			buf: match size {
				0 => &[],
				// Safe since libva maps `size` bytes at the non-null `data` until `self` drops,
				// and the slice borrows `self`.
				_ => unsafe { std::slice::from_raw_parts(data, size) },
			},
		})
	}
}

impl<'p> Drop for MappedCodedBuffer<'p> {
	fn drop(&mut self) {
		let display = self.buffer.0.context.display();
		// Safe because `new` mapped the buffer, and no segment borrowed from `self` outlives it.
		let status = va_check(unsafe { display.api().vaUnmapBuffer(display.handle(), self.buffer.id()) });

		if let Err(e) = status {
			error!("vaUnmapBuffer failed: {e}");
		}
	}
}

/// Abstraction over the `EncMiscParameterBuffer` types we support.
pub enum EncMiscParameter {
	/// Wrapper over `VAEncMiscParameterBuffer` with `VAEncMiscParameterFrameRate`.
	FrameRate(EncMiscParameterFrameRate),
	/// Wrapper over `VAEncMiscParameterBuffer` with `VAEncMiscParameterRateControl`.
	RateControl(EncMiscParameterRateControl),
	/// Wrapper over `VAEncMiscParameterBuffer` with `VAEncMiscParameterHRD`.
	Hrd(EncMiscParameterHRD),
}

/// Abstraction over the `VAEncPackedHeaderType` enum values we support.
#[repr(u32)]
pub enum EncPackedHeaderType {
	/// Sequence header
	Sequence = bindings::VAEncPackedHeaderType::VAEncPackedHeaderSequence,
	/// Picture header
	Picture = bindings::VAEncPackedHeaderType::VAEncPackedHeaderPicture,
	/// Slice header
	Slice = bindings::VAEncPackedHeaderType::VAEncPackedHeaderSlice,
}

/// Abstraction over `EncPackedHeaderParameterBuffer` types we support
pub struct EncPackedHeaderParameter(Box<bindings::VAEncPackedHeaderParameterBuffer>);

impl EncPackedHeaderParameter {
	/// Creates a new `EncPackedHeaderParameter` from the given `VAEncPackedHeaderParameterBuffer`.
	pub fn new(type_: EncPackedHeaderType, length_in_bits: u32, has_emulation: bool) -> Self {
		Self(Box::new(bindings::VAEncPackedHeaderParameterBuffer {
			type_: type_ as _,
			bit_length: length_in_bits,
			has_emulation_bytes: has_emulation as u8,
			..Default::default()
		}))
	}

	/// Returns a mutable reference to the inner `VAEncPackedHeaderParameterBuffer`.
	pub fn inner_mut(&mut self) -> &mut bindings::VAEncPackedHeaderParameterBuffer {
		&mut self.0
	}
}

#[cfg(test)]
mod test;
