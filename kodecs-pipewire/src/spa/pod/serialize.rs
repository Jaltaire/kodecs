use super::{CanonicalFixedSizedPod as Fixed, ChoiceValue, Value, ValueArray, frame::Codec, frame::invalid};
use crate::spa::{
	sys,
	utils::{Choice, ChoiceEnum},
};
use std::io::{Result, Write};
/// Writes native-endian, eight-byte padded SPA frames.
pub struct PodSerializer;
impl PodSerializer {
	/// Write one padded frame, returning the writer and byte count including padding.
	/// May block on the writer. Propagates write errors and returns `InvalidData` for
	/// strings containing NUL, nested objects or lengths that cannot be encoded.
	pub fn serialize<W: Write>(mut writer: W, value: &Value) -> Result<(W, u64)> {
		let mut bytes = Vec::new();
		frame(&mut bytes, value)?;
		writer.write_all(&bytes)?;
		Ok((writer, bytes.len() as u64))
	}
}
fn word(out: &mut Vec<u8>, value: u32) {
	out.extend(value.to_ne_bytes());
}
fn array<T: Fixed + Codec>(out: &mut Vec<u8>, values: &[T]) {
	word(out, T::SIZE as u32);
	word(out, T::TYPE);
	for value in values {
		value.encode(out);
	}
}
fn choice<T: Fixed + Codec>(out: &mut Vec<u8>, choice: &Choice<T>) {
	use ChoiceEnum::*;
	let kind = match choice.1 {
		None(_) => sys::SPA_CHOICE_None,
		Range { .. } => sys::SPA_CHOICE_Range,
		Step { .. } => sys::SPA_CHOICE_Step,
		Enum { .. } => sys::SPA_CHOICE_Enum,
		Flags { .. } => sys::SPA_CHOICE_Flags,
	};
	word(out, kind);
	word(out, choice.0.bits());
	word(out, T::SIZE as u32);
	word(out, T::TYPE);
	match &choice.1 {
		None(v) => v.encode(out),
		Range { default, min, max } => {
			for v in [default, min, max] {
				v.encode(out)
			}
		}
		Step {
			default,
			min,
			max,
			step,
		} => {
			for v in [default, min, max, step] {
				v.encode(out)
			}
		}
		Enum {
			default,
			alternatives: vs,
		}
		| Flags { default, flags: vs } => {
			default.encode(out);
			for v in vs {
				v.encode(out)
			}
		}
	}
}
fn frame(out: &mut Vec<u8>, value: &Value) -> Result<()> {
	let start = out.len();
	out.extend([0; 8]);
	let kind = match value {
		Value::None => sys::SPA_TYPE_None,
		Value::String(s) => {
			if s.as_bytes().contains(&0) {
				return Err(invalid());
			}
			out.extend(s.as_bytes());
			out.push(0);
			sys::SPA_TYPE_String
		}
		Value::Bytes(b) => {
			out.extend(b);
			sys::SPA_TYPE_Bytes
		}
		Value::Object(o) => {
			word(out, o.type_);
			word(out, o.id);
			for p in &o.properties {
				if matches!(p.value, Value::Object(_)) {
					return Err(invalid());
				}
				word(out, p.key);
				word(out, p.flags.bits());
				frame(out, &p.value)?;
			}
			sys::SPA_TYPE_Object
		}
		Value::Bool(v) => {
			v.encode(out);
			sys::SPA_TYPE_Bool
		}
		Value::Int(v) => {
			v.encode(out);
			sys::SPA_TYPE_Int
		}
		Value::Long(v) => {
			v.encode(out);
			sys::SPA_TYPE_Long
		}
		Value::Id(v) => {
			v.encode(out);
			sys::SPA_TYPE_Id
		}
		Value::Fraction(v) => {
			v.encode(out);
			sys::SPA_TYPE_Fraction
		}
		Value::Rectangle(v) => {
			v.encode(out);
			sys::SPA_TYPE_Rectangle
		}
		Value::Float(v) => {
			v.encode(out);
			sys::SPA_TYPE_Float
		}
		Value::Double(v) => {
			v.encode(out);
			sys::SPA_TYPE_Double
		}
		Value::Fd(v) => {
			v.encode(out);
			sys::SPA_TYPE_Fd
		}
		Value::ValueArray(v) => {
			match v {
				ValueArray::Bool(v) => array(out, v),
				ValueArray::Int(v) => array(out, v),
				ValueArray::Long(v) => array(out, v),
				ValueArray::Id(v) => array(out, v),
				ValueArray::Fraction(v) => array(out, v),
				ValueArray::Rectangle(v) => array(out, v),
				ValueArray::Float(v) => array(out, v),
				ValueArray::Double(v) => array(out, v),
				ValueArray::Fd(v) => array(out, v),
			}
			sys::SPA_TYPE_Array
		}
		Value::Choice(v) => {
			match v {
				ChoiceValue::Bool(v) => choice(out, v),
				ChoiceValue::Int(v) => choice(out, v),
				ChoiceValue::Long(v) => choice(out, v),
				ChoiceValue::Id(v) => choice(out, v),
				ChoiceValue::Fraction(v) => choice(out, v),
				ChoiceValue::Rectangle(v) => choice(out, v),
				ChoiceValue::Float(v) => choice(out, v),
				ChoiceValue::Double(v) => choice(out, v),
				ChoiceValue::Fd(v) => choice(out, v),
			}
			sys::SPA_TYPE_Choice
		}
	};
	// `out` holds `start` bytes, then this frame's header, then its body.
	let (_, frame) = out.split_at_mut_checked(start).ok_or_else(invalid)?;
	let (header, body) = frame.split_first_chunk_mut::<8>().ok_or_else(invalid)?;
	let len = u32::try_from(body.len()).map_err(|_| invalid())?;
	header[..4].copy_from_slice(&len.to_ne_bytes());
	header[4..].copy_from_slice(&kind.to_ne_bytes());
	out.resize(out.len().checked_next_multiple_of(8).ok_or_else(invalid)?, 0);
	Ok(())
}
