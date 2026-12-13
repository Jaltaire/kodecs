use crate::amf0::{Properties, Value};
use std::collections::HashMap;

pub(super) const FOURCC_CAN_DECODE: u32 = 0x01;
pub(super) const FOURCC_CAN_FORWARD: u32 = 0x04;

/// The most entries one FourCC advertisement may carry. Enhanced RTMP defines about a dozen
/// codecs, so a longer one is malformed and is ignored like any other malformed value, which
/// keeps a single connect message from retaining a list as long as the message.
const MAX_FOURCC_ENTRIES: usize = 64;

/// The Enhanced RTMP FourCCs a peer advertised for one media kind.
#[derive(Debug, PartialEq, Clone, Default)]
pub struct FourCcSupport {
	/// Whether the peer advertised the `*` wildcard.
	pub any: bool,
	/// The explicit FourCC allow-list.
	pub fourccs: Vec<[u8; 4]>,
}

/// An AMF0 number that is exactly a `u32`, as identifiers and bitmasks must be.
pub(super) fn exact_u32(number: f64) -> Option<u32> {
	// NaN and infinities fail the round trip, as do fractions and out-of-range values,
	// which `as` would otherwise truncate or saturate.
	let value = number as u32;
	(f64::from(value) == number).then_some(value)
}

pub(super) fn parse_caps_ex(properties: Properties<'_>) -> u32 {
	match properties.get("capsEx") {
		Some(Value::Number(number)) => exact_u32(number).unwrap_or(0),
		_ => 0,
	}
}

pub(super) fn parse_fourcc_list(value: Value<'_>) -> FourCcSupport {
	let mut support = FourCcSupport::default();
	match value {
		Value::StrictArray(values) if values.len() <= MAX_FOURCC_ENTRIES => {
			for value in values {
				if let Value::Utf8String(name) = value {
					add_fourcc(&mut support, name);
				}
			}
		}
		// An ECMA array form: its keys are indices, and only the final value for a key
		// advertises a codec.
		Value::Object(properties) if properties.count() <= MAX_FOURCC_ENTRIES => {
			let mut names = HashMap::new();
			for (key, value) in properties {
				if let Value::Utf8String(name) = value {
					names.insert(key, name);
				} else {
					names.remove(key);
				}
			}
			for name in names.into_values() {
				add_fourcc(&mut support, name);
			}
		}
		Value::Utf8String(s) => {
			let parts = s
				.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
				.filter(|part| !part.is_empty());
			if parts.clone().count() <= MAX_FOURCC_ENTRIES {
				for part in parts {
					add_fourcc(&mut support, part);
				}
			}
		}
		_ => {}
	}
	support.fourccs.sort_unstable();
	support.fourccs.dedup();
	support
}

pub(super) fn parse_fourcc_info_map(value: Value<'_>, accepted: u32) -> FourCcSupport {
	let mut support = FourCcSupport::default();
	let Value::Object(properties) = value else {
		return support;
	};
	if properties.count() > MAX_FOURCC_ENTRIES {
		return support;
	}
	let mut codecs = HashMap::new();
	for (name, value) in properties {
		let supported =
			matches!(value, Value::Number(mask) if exact_u32(mask).is_some_and(|mask| mask & accepted != 0));
		if name == "*" {
			support.any = supported;
		} else if let Ok(fourcc) = <[u8; 4]>::try_from(name.as_bytes()) {
			codecs.insert(fourcc, supported);
		}
	}
	support.fourccs = codecs
		.into_iter()
		.filter_map(|(fourcc, supported)| supported.then_some(fourcc))
		.collect();
	support.fourccs.sort_unstable();
	support
}

fn add_fourcc(support: &mut FourCcSupport, name: &str) {
	if name == "*" {
		support.any = true;
	} else if let Ok(fourcc) = <[u8; 4]>::try_from(name.as_bytes()) {
		support.fourccs.push(fourcc);
	}
}

pub(super) fn merge_fourcc_support(target: &mut FourCcSupport, source: FourCcSupport) {
	target.any |= source.any;
	target.fourccs.extend(source.fourccs);
	target.fourccs.sort_unstable();
	target.fourccs.dedup();
}

#[cfg(test)]
mod test;
