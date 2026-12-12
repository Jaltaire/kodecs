//! x264's and libvmaf's C APIs, as `build.rs` binds them.

#![expect(clippy::allow_attributes, reason = "bindgen emits outer allowances")]
#![allow(
	non_camel_case_types,
	non_snake_case,
	non_upper_case_globals,
	dead_code,
	unsafe_op_in_unsafe_fn,
	clippy::all,
	clippy::allow_attributes_without_reason,
	reason = "bindgen's output, named and laid out as the C headers are"
)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
