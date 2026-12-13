use super::{
	CanonicalFixedSizedPod as Fixed, ChoiceValue, Object, PodObject, Property, Value, ValueArray,
	frame::Codec,
	frame::{invalid, split, word},
};
use crate::spa::{
	sys,
	utils::{Choice, ChoiceEnum, ChoiceFlags, Fd, Fraction, Id, Rectangle},
};
use std::io::Result;
/// Reads a streaming POD frame and returns the unused bytes.
pub struct PodDeserializer;
impl PodDeserializer {
	/// Decode the first padded frame, returning the remaining bytes and the owned value.
	/// Returns `InvalidData` for truncated or unsupported frames and malformed value bodies.
	pub fn deserialize_any_from(input: &[u8]) -> Result<(&[u8], Value)> {
		let (kind, body, rest) = split(input)?;
		Ok((
			rest,
			if kind == sys::SPA_TYPE_Object {
				Value::Object(object(body)?)
			} else {
				leaf(kind, body)?
			},
		))
	}
}
fn object(body: &[u8]) -> Result<Object> {
	let o = PodObject::parse(body)?;
	let properties = o
		.properties
		.into_iter()
		.map(|p| {
			Ok(Property {
				key: p.key,
				flags: p.flags(),
				value: p.value()?,
			})
		})
		.collect::<Result<_>>()?;
	Ok(Object {
		type_: o.type_,
		id: o.id,
		properties,
	})
}
fn choice<T: Fixed + Codec>(kind: u32, flags: u32, values: &[T]) -> Result<Choice<T>> {
	let (&default, rest) = values.split_first().ok_or_else(invalid)?;
	let c = match (kind, rest) {
		(sys::SPA_CHOICE_None, _) => ChoiceEnum::None(default),
		(sys::SPA_CHOICE_Range, &[min, max, ..]) => ChoiceEnum::Range { default, min, max },
		(sys::SPA_CHOICE_Step, &[min, max, step, ..]) => ChoiceEnum::Step {
			default,
			min,
			max,
			step,
		},
		(sys::SPA_CHOICE_Enum, _) => ChoiceEnum::Enum {
			default,
			alternatives: rest.to_vec(),
		},
		(sys::SPA_CHOICE_Flags, _) => ChoiceEnum::Flags {
			default,
			flags: rest.to_vec(),
		},
		_ => return Err(invalid()),
	};
	Ok(Choice(ChoiceFlags::from_bits_retain(flags), c))
}
pub(super) fn leaf(kind: u32, mut body: &[u8]) -> Result<Value> {
	Ok(match kind {
		sys::SPA_TYPE_None if body.is_empty() => Value::None,
		sys::SPA_TYPE_String => Value::String(
			std::ffi::CStr::from_bytes_with_nul(body)
				.map_err(|_| invalid())?
				.to_str()
				.map_err(|_| invalid())?
				.to_owned(),
		),
		sys::SPA_TYPE_Bytes => Value::Bytes(body.to_vec()),
		sys::SPA_TYPE_Bool => Value::Bool(bool::decode(body)?),
		sys::SPA_TYPE_Int => Value::Int(i32::decode(body)?),
		sys::SPA_TYPE_Long => Value::Long(i64::decode(body)?),
		sys::SPA_TYPE_Id => Value::Id(Id::decode(body)?),
		sys::SPA_TYPE_Fraction => Value::Fraction(Fraction::decode(body)?),
		sys::SPA_TYPE_Rectangle => Value::Rectangle(Rectangle::decode(body)?),
		sys::SPA_TYPE_Float => Value::Float(f32::decode(body)?),
		sys::SPA_TYPE_Double => Value::Double(f64::decode(body)?),
		sys::SPA_TYPE_Fd => Value::Fd(Fd::decode(body)?),

		sys::SPA_TYPE_Array | sys::SPA_TYPE_Choice => {
			let descriptor = if kind == sys::SPA_TYPE_Choice {
				Some((word(&mut body)?, word(&mut body)?))
			} else {
				None
			};
			let width = word(&mut body)? as usize;
			let child = word(&mut body)?;
			if width == 0 || !body.len().is_multiple_of(width) {
				return Err(invalid());
			}
			macro_rules! elements {
				($ty:ty,$variant:ident) => {{
					if width != <$ty>::SIZE {
						return Err(invalid());
					}
					let values = body
						.chunks_exact(width)
						.map(<$ty>::decode)
						.collect::<Result<Vec<_>>>()?;
					if let Some((kind, flags)) = descriptor {
						Value::Choice(ChoiceValue::$variant(choice(kind, flags, &values)?))
					} else {
						Value::ValueArray(ValueArray::$variant(values))
					}
				}};
			}
			match child {
				sys::SPA_TYPE_Bool => elements!(bool, Bool),
				sys::SPA_TYPE_Int => elements!(i32, Int),
				sys::SPA_TYPE_Long => elements!(i64, Long),
				sys::SPA_TYPE_Id => elements!(Id, Id),
				sys::SPA_TYPE_Fraction => elements!(Fraction, Fraction),
				sys::SPA_TYPE_Rectangle => elements!(Rectangle, Rectangle),
				sys::SPA_TYPE_Float => elements!(f32, Float),
				sys::SPA_TYPE_Double => elements!(f64, Double),
				sys::SPA_TYPE_Fd => elements!(Fd, Fd),
				_ => return Err(invalid()),
			}
		}
		_ => return Err(invalid()),
	})
}
