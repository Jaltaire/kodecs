// Copyright 2025 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Wrappers around `VAProcPipeline` types.

use crate::bindings;
use std::ptr;

/// Wrapper over the `VAProcColorProperties` ffi type.
pub struct ProcColorProperties(bindings::VAProcColorProperties);

impl ProcColorProperties {
	/// Creates the bindgen field
	pub fn new(
		chroma_sample_location: u8,
		color_range: u8,
		colour_primaries: u8,
		transfer_characteristics: u8,
		matrix_coefficients: u8,
	) -> Self {
		Self(bindings::VAProcColorProperties {
			chroma_sample_location,
			color_range,
			colour_primaries,
			transfer_characteristics,
			matrix_coefficients,
			reserved: Default::default(),
		})
	}
}

impl Default for ProcColorProperties {
	fn default() -> Self {
		Self::new(0, 0, 0, 0, 0)
	}
}

/// Wrapper over the `VAProcPipelineParameterBuffer` FFI type, for a whole-surface blit.
///
/// Every pointer in the C struct stays null: no regions (the whole input onto the whole output),
/// filters, references, or additional outputs. `vaCreateBuffer` copies only the struct, and the
/// driver follows its pointers later, at `vaRenderPicture`, so anything they named would have to
/// outlive the buffer.
pub struct ProcPipelineParameterBuffer(Box<bindings::VAProcPipelineParameterBuffer>);

impl ProcPipelineParameterBuffer {
	/// Creates the wrapper, converting `surface` between the given color standards and properties.
	pub fn new(
		surface: bindings::VASurfaceID,
		surface_color_standard: u8,
		output_color_standard: u8,
		input_color_properties: ProcColorProperties,
		output_color_properties: ProcColorProperties,
	) -> Self {
		Self(Box::new(bindings::VAProcPipelineParameterBuffer {
			surface,
			surface_region: ptr::null(),
			surface_color_standard: surface_color_standard as _,
			output_region: ptr::null(),
			output_background_color: 0,
			output_color_standard: output_color_standard as _,
			pipeline_flags: 0,
			filter_flags: 0,
			filters: ptr::null_mut(),
			num_filters: 0,
			forward_references: ptr::null_mut(),
			num_forward_references: 0,
			backward_references: ptr::null_mut(),
			num_backward_references: 0,
			rotation_state: 0,
			blend_state: ptr::null(),
			mirror_state: 0,
			additional_outputs: ptr::null_mut(),
			num_additional_outputs: 0,
			input_surface_flag: 0,
			output_surface_flag: 0,
			input_color_properties: input_color_properties.0,
			output_color_properties: output_color_properties.0,
			processing_mode: 0,
			output_hdr_metadata: ptr::null_mut(),
			va_reserved: Default::default(),
		}))
	}

	pub(crate) fn inner_mut(&mut self) -> &mut bindings::VAProcPipelineParameterBuffer {
		&mut self.0
	}
}

#[cfg(test)]
mod test;
