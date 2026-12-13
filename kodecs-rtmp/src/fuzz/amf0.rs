//! The `amf0` target: AMF0 messages read through the session's borrowed views.

use super::Seed;
use crate::amf0::{Amf0Value, Value, allocation::measure, serialize};
use crate::messages::{Amf0Message, MessagePayload};

/// The AMF0 message types, selected by the input's first byte: AMF3 data, AMF3 command (AMF0
/// behind a zero byte), AMF0 data, and AMF0 command.
const TYPES: &[u8] = &[15, 17, 18, 20];

/// An AMF0 message read through the session's views, every value walked, with no allocation.
///
/// The leading byte picks the message type; the rest is its body. Measures only when the binary
/// registers [`Counting`](super::Counting) as its global allocator; this crate's tests and the
/// `fuzz/` target do.
pub fn amf0(data: &[u8]) -> bool {
	let Some((&selector, body)) = data.split_first() else {
		return false;
	};
	let payload = MessagePayload {
		type_id: TYPES[selector as usize % TYPES.len()],
		data: bytes::Bytes::copy_from_slice(body),
		..MessagePayload::new()
	};

	let (decoded, peak) = measure(|| match payload.amf0() {
		Ok(Some(Amf0Message::Command {
			name,
			object,
			arguments,
			..
		})) => {
			std::hint::black_box(name);
			walk(object);
			arguments.for_each(walk);
			true
		}
		Ok(Some(Amf0Message::Data(values))) => {
			values.for_each(walk);
			true
		}
		Ok(None) | Err(_) => false,
	});
	assert_eq!(peak, 0, "reading {} AMF0 bytes allocated", body.len());
	decoded
}

/// Visit every value nested in `value`, and look a property up the way a session does.
fn walk(value: Value<'_>) {
	match value {
		Value::Object(properties) => {
			std::hint::black_box(properties.get("width"));
			for (name, value) in properties {
				std::hint::black_box(name);
				walk(value);
			}
		}
		Value::StrictArray(values) => values.for_each(walk),
		value => {
			std::hint::black_box(value);
		}
	}
}

/// The commands and metadata a publisher sends, one per message type.
pub(super) fn seeds() -> Vec<Seed> {
	let object = |properties: &[(&str, Amf0Value)]| {
		Amf0Value::Object(
			properties
				.iter()
				.map(|(name, value)| (name.to_string(), value.clone()))
				.collect(),
		)
	};
	let string = |value: &str| Amf0Value::Utf8String(value.into());

	let connect = vec![
		string("connect"),
		Amf0Value::Number(1.0),
		object(&[
			("app", string("live")),
			("tcUrl", string("rtmp://localhost/live")),
			("fpad", Amf0Value::Boolean(false)),
			(
				"fourCcList",
				Amf0Value::StrictArray(vec![string("av01"), string("hvc1")]),
			),
		]),
	];
	let publish = vec![
		string("publish"),
		Amf0Value::Number(5.0),
		Amf0Value::Null,
		string("stream"),
		string("live"),
	];
	let metadata = vec![
		string("@setDataFrame"),
		string("onMetaData"),
		object(&[
			("width", Amf0Value::Number(1280.0)),
			("height", Amf0Value::Number(720.0)),
			("videocodecid", Amf0Value::Number(7.0)),
			("framerate", Amf0Value::Number(30.0)),
			("encoder", string("obs")),
			("nested", object(&[("undefined", Amf0Value::Undefined)])),
		]),
	];

	let mut seeds = Vec::new();
	for (selector, values) in [
		(1u8, &connect),
		(3, &connect),
		(3, &publish),
		(0, &metadata),
		(2, &metadata),
	] {
		let mut data = vec![selector];
		// An AMF3 command wraps its AMF0 behind a zero byte.
		if TYPES[selector as usize] == 17 {
			data.push(0);
		}
		data.extend(serialize(values).expect("the seed serializes"));
		seeds.push(Seed { target: "amf0", data });
	}
	seeds
}
