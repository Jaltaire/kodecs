use super::allocation::measure;
use super::*;
use proptest::prelude::*;

/// Owned values the serializer can encode. NaN is left out because it never equals itself.
fn value() -> impl Strategy<Value = Amf0Value> {
	let leaf = prop_oneof![
		any::<f64>()
			.prop_filter("NaN never equals itself", |number| !number.is_nan())
			.prop_map(Amf0Value::Number),
		any::<bool>().prop_map(Amf0Value::Boolean),
		".{0,12}".prop_map(Amf0Value::Utf8String),
		Just(Amf0Value::Null),
		Just(Amf0Value::Undefined),
	];
	leaf.prop_recursive(4, 48, 6, |inner| {
		prop_oneof![
			prop::collection::hash_map(".{0,8}", inner.clone(), 0..6).prop_map(Amf0Value::Object),
			prop::collection::vec(inner, 0..6).prop_map(Amf0Value::StrictArray),
		]
	})
}

/// Visits every nested value through the borrowed views, allocating nothing.
fn walk(value: Value<'_>) -> usize {
	match value {
		Value::Object(properties) => 1 + properties.map(|(_, value)| walk(value)).sum::<usize>(),
		Value::StrictArray(values) => 1 + values.map(walk).sum::<usize>(),
		_ => 1,
	}
}

fn count(value: &Amf0Value) -> usize {
	match value {
		Amf0Value::Object(properties) => 1 + properties.values().map(count).sum::<usize>(),
		Amf0Value::StrictArray(values) => 1 + values.iter().map(count).sum::<usize>(),
		_ => 1,
	}
}

proptest! {
	/// The borrowed views decode exactly what the owned serializer encoded, and reading
	/// every nested value through them allocates nothing.
	#[test]
	fn borrowed_views_match_owned_values(values in prop::collection::vec(value(), 0..6)) {
		let bytes = serialize(&values).unwrap();
		let decoded = Values::decode(&bytes).unwrap();
		prop_assert_eq!(decoded.len(), values.len());
		prop_assert_eq!(decoded.map(Value::into_owned).collect::<Vec<_>>(), values.clone());

		let (visited, peak) = measure(|| Values::decode(&bytes).map(|values| values.map(walk).sum::<usize>()));
		prop_assert_eq!(visited.unwrap(), values.iter().map(count).sum::<usize>());
		prop_assert_eq!(peak, 0);
	}

	/// AMF0 2.3: a boolean is false only when its byte is zero.
	#[test]
	fn any_nonzero_boolean_byte_is_true(byte in any::<u8>()) {
		let bytes = [markers::BOOLEAN_MARKER, byte];
		let decoded: Vec<_> = Values::decode(&bytes).unwrap().collect();
		prop_assert!(matches!(decoded[..], [Value::Boolean(value)] if value == (byte != 0)));
	}
}
