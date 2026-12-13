use super::*;
use crate::amf0::{self, Amf0Value, Values};
use std::collections::HashMap;

/// Decodes `value` and passes its borrowed view to `parse`.
fn with_value<T>(value: Amf0Value, parse: impl FnOnce(Value<'_>) -> T) -> T {
	let bytes = amf0::serialize(&vec![value]).unwrap();
	parse(Values::decode(&bytes).unwrap().next().unwrap())
}

fn info_map(entries: impl IntoIterator<Item = (String, f64)>) -> Amf0Value {
	Amf0Value::Object(
		entries
			.into_iter()
			.map(|(name, mask)| (name, Amf0Value::Number(mask)))
			.collect(),
	)
}

#[test]
fn only_exact_u32_numbers_convert() {
	for (number, expected) in [
		(0.0, Some(0)),
		(-0.0, Some(0)),
		(3.0, Some(3)),
		(4294967295.0, Some(u32::MAX)),
		(4294967296.0, None),
		(-1.0, None),
		(1.5, None),
		(f64::NAN, None),
		(f64::INFINITY, None),
		(f64::NEG_INFINITY, None),
	] {
		assert_eq!(exact_u32(number), expected, "{number}");
	}
}

/// An infinite or fractional mask advertises nothing, rather than every capability bit.
#[test]
fn non_integer_masks_advertise_nothing() {
	for mask in [f64::INFINITY, f64::NAN, 1.5, -1.0, 4294967297.0] {
		let support = with_value(info_map([("hvc1".into(), mask), ("*".into(), mask)]), |value| {
			parse_fourcc_info_map(value, FOURCC_CAN_DECODE)
		});
		assert_eq!(support, FourCcSupport::default(), "{mask}");
		let caps = with_value(
			Amf0Value::Object(HashMap::from([("capsEx".into(), Amf0Value::Number(mask))])),
			|value| parse_caps_ex(value.get_object_properties().unwrap()),
		);
		assert_eq!(caps, 0, "{mask}");
	}
}

/// The object form of `fourCcList` is an ECMA array: its keys are indices, not codecs.
#[test]
fn object_list_keys_are_not_fourccs() {
	let list = Amf0Value::Object(HashMap::from([
		("hvc1".into(), Amf0Value::Number(1.0)),
		("av01".into(), Amf0Value::Utf8String("Opus".into())),
	]));
	let support = with_value(list, parse_fourcc_list);
	assert_eq!(support.fourccs, vec![*b"Opus"]);
}

/// Each advertisement form holds at most `MAX_FOURCC_ENTRIES` entries; a longer one is
/// malformed and ignored whole.
#[test]
fn advertisements_beyond_the_entry_bound_are_ignored() {
	let names = |count: usize| (0..count).map(|index| format!("{index:04}")).collect::<Vec<_>>();
	for count in [MAX_FOURCC_ENTRIES, MAX_FOURCC_ENTRIES + 1] {
		let expected = if count <= MAX_FOURCC_ENTRIES { count } else { 0 };
		let forms = [
			Amf0Value::StrictArray(names(count).into_iter().map(Amf0Value::Utf8String).collect()),
			Amf0Value::Object(
				names(count)
					.into_iter()
					.enumerate()
					.map(|(index, name)| (index.to_string(), Amf0Value::Utf8String(name)))
					.collect(),
			),
			Amf0Value::Utf8String(names(count).join(",")),
			// Runs of separators delimit one entry, not several.
			Amf0Value::Utf8String(names(count).join(", ")),
		];
		for form in forms {
			let support = with_value(form.clone(), parse_fourcc_list);
			assert_eq!(support.fourccs.len(), expected, "{count} entries as {form:?}");
		}
		let support = with_value(info_map(names(count).into_iter().map(|name| (name, 1.0))), |value| {
			parse_fourcc_info_map(value, FOURCC_CAN_DECODE)
		});
		assert_eq!(support.fourccs.len(), expected, "{count} map entries");
	}
}
