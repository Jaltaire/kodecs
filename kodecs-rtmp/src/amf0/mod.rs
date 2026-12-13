//! AMF0 codec forked from rml_amf0 0.3.0 (MIT, Matthew Shapiro); see the crate's LICENSE.
//! Container nesting is limited to 64 levels when decoding.

#[cfg(any(test, feature = "fuzz"))]
pub(crate) mod allocation;

mod deserialization;
#[cfg(test)]
mod test;
pub use deserialization::{Properties, Value, Values};
mod errors;
mod serialization;

#[cfg(test)]
pub use deserialization::deserialize;
pub use errors::{Amf0DeserializationError, Amf0SerializationError};
pub use serialization::serialize;

use std::collections::HashMap;

/// An Enum representing the different supported types of Amf0 values
#[derive(PartialEq, Debug, Clone)]
pub enum Amf0Value {
	Number(f64),
	Boolean(bool),
	Utf8String(String),
	Object(HashMap<String, Amf0Value>),
	StrictArray(Vec<Amf0Value>),
	Null,
	Undefined,
}

mod markers {
	pub(super) const NUMBER_MARKER: u8 = 0;
	pub(super) const BOOLEAN_MARKER: u8 = 1;
	pub(super) const STRING_MARKER: u8 = 2;
	pub(super) const OBJECT_MARKER: u8 = 3;
	pub(super) const NULL_MARKER: u8 = 5;
	pub(super) const UNDEFINED_MARKER: u8 = 6;
	pub(super) const ECMA_ARRAY_MARKER: u8 = 8;
	pub(super) const OBJECT_END_MARKER: u8 = 9;
	pub(super) const STRICT_ARRAY_MARKER: u8 = 10;
	pub(super) const UTF_8_EMPTY_MARKER: u16 = 0;
}
