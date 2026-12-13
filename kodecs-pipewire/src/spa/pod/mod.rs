//! Native-endian SPA POD frames.
/// Decode native-endian SPA frames.
pub mod deserialize;
mod frame;
/// Encode native-endian SPA frames.
pub mod serialize;
use crate::spa::utils::{Choice, Fd, Fraction, Id, Rectangle};
pub use PropertyFlags as PodPropFlags;
use bitflags::bitflags;
pub use frame::{CanonicalFixedSizedPod, Pod, PodObject, PodProp};
/// A typed pod value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
	/// no value or a NULL pointer.
	None,
	/// a boolean value.
	Bool(bool),
	/// an enumerated value.
	Id(Id),
	/// a 32 bits integer.
	Int(i32),
	/// a 64 bits integer.
	Long(i64),
	/// a 32 bits floating.
	Float(f32),
	/// a 64 bits floating.
	Double(f64),
	/// a string.
	String(String),
	/// a byte array.
	Bytes(Vec<u8>),
	/// a rectangle with width and height.
	Rectangle(Rectangle),
	/// a fraction with numerator and denominator.
	Fraction(Fraction),
	/// a file descriptor.
	Fd(Fd),
	/// an array of same type objects.
	ValueArray(ValueArray),

	/// an object.
	Object(Object),
	/// a choice.
	Choice(ChoiceValue),
}

/// an array of same type objects.
#[derive(Debug, Clone, PartialEq)]
pub enum ValueArray {
	/// an array of booleans.
	Bool(Vec<bool>),
	/// an array of Id.
	Id(Vec<Id>),
	/// an array of 32 bits integer.
	Int(Vec<i32>),
	/// an array of 64 bits integer.
	Long(Vec<i64>),
	/// an array of 32 bits floating.
	Float(Vec<f32>),
	/// an array of 64 bits floating.
	Double(Vec<f64>),
	/// an array of Rectangle.
	Rectangle(Vec<Rectangle>),
	/// an array of Fraction.
	Fraction(Vec<Fraction>),
	/// an array of Fd.
	Fd(Vec<Fd>),
}

/// A typed choice.
#[derive(Debug, Clone, PartialEq)]
pub enum ChoiceValue {
	/// Choice on boolean values.
	Bool(Choice<bool>),
	/// Choice on 32 bits integer values.
	Int(Choice<i32>),
	/// Choice on 64 bits integer values.
	Long(Choice<i64>),
	/// Choice on 32 bits floating values.
	Float(Choice<f32>),
	/// Choice on 64 bits floating values.
	Double(Choice<f64>),
	/// Choice on id values.
	Id(Choice<Id>),
	/// Choice on rectangle values.
	Rectangle(Choice<Rectangle>),
	/// Choice on fraction values.
	Fraction(Choice<Fraction>),
	/// Choice on fd values.
	Fd(Choice<Fd>),
}

/// An object from a pod.
#[derive(Debug, Clone, PartialEq)]
pub struct Object {
	/// the object type.
	pub type_: u32,
	/// the object id.
	pub id: u32,
	/// the object properties.
	pub properties: Vec<Property>,
}

/// Construct a format object or property.
#[doc(hidden)]
#[macro_export]
macro_rules! __object__ {
    ($type_:expr, $id:expr, $($properties:expr),* $(,)?) => {
        $crate::spa::pod::Object {
            type_: $type_.as_raw(),
            id: $id.as_raw(),
            properties: [ $( $properties, )* ].to_vec(),
        }
    };
}
#[doc(inline)]
pub use __object__ as object;

/// An object property.
#[derive(Debug, Clone, PartialEq)]
pub struct Property {
	/// key of the property, list of valid keys depends on the object type.
	pub key: u32,
	/// flags for the property.
	pub flags: PropertyFlags,
	/// value of the property.
	pub value: Value,
}

impl Property {
	/// Build a property with no flags.
	pub fn new(key: u32, value: Value) -> Self {
		Self {
			key,
			value,
			flags: PropertyFlags::empty(),
		}
	}
}

bitflags! {
	/// Property flags
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct PropertyFlags: u32 {
		// These flags are redefinitions from
		// https://gitlab.freedesktop.org/pipewire/pipewire/-/blob/master/spa/include/spa/pod/pod.h
		/// Property is read-only.
		const READONLY = crate::spa::sys::SPA_POD_PROP_FLAG_READONLY;
		/// Property is some sort of hardware parameter.
		const HARDWARE = crate::spa::sys::SPA_POD_PROP_FLAG_HARDWARE;
		/// Property contains a dictionary struct.
		const HINT_DICT = crate::spa::sys::SPA_POD_PROP_FLAG_HINT_DICT;
		/// Property is mandatory.
		const MANDATORY = crate::spa::sys::SPA_POD_PROP_FLAG_MANDATORY;
		/// Property choices need no fixation.
		const DONT_FIXATE = crate::spa::sys::SPA_POD_PROP_FLAG_DONT_FIXATE;
	}
}

/// Construct a format object or property.
#[doc(hidden)]
#[macro_export]
macro_rules! __property__ {
    ($key:expr, $value:expr) => {
        $crate::spa::pod::Property {
            key: $key.as_raw(),
            flags: $crate::spa::pod::PropertyFlags::empty(),
            value: $value,
        }
    };

    ($key:expr, Id, $value:expr) => {
        $crate::spa::pod::property!($key, $crate::spa::pod::Value::Id($crate::spa::utils::Id($value.as_raw())))
    };

    ($key:expr, $type_:ident, $value:expr) => {
        $crate::spa::pod::property!($key, $crate::spa::pod::Value::$type_($value))
    };

    ($key:expr, Choice, Enum, Id, $default:expr, $($alternative:expr),+ $(,)?) => {
        $crate::spa::pod::property!(
            $key,
            $crate::spa::pod::Value::Choice($crate::spa::pod::ChoiceValue::Id(
                $crate::spa::utils::Choice::<$crate::spa::utils::Id>(
                    $crate::spa::utils::ChoiceFlags::empty(),
                    $crate::spa::utils::ChoiceEnum::<$crate::spa::utils::Id>::Enum {
                        default: $crate::spa::utils::Id($default.as_raw()),
                        alternatives: [ $( $crate::spa::utils::Id($alternative.as_raw()), )+ ].to_vec()
                    }
                )
            ))
        )
    };

    ($key:expr, Choice, Enum, $type_:ident, $default:expr, $($alternative:expr),+ $(,)?) => {
        $crate::spa::pod::property!(
            $key,
            $crate::spa::pod::Value::Choice($crate::spa::pod::ChoiceValue::$type_(
                $crate::spa::utils::Choice(
                    $crate::spa::utils::ChoiceFlags::empty(),
                    $crate::spa::utils::ChoiceEnum::Enum {
                        default: $default,
                        alternatives: [ $( $alternative, )+ ].to_vec()
                    }
                )
            ))
        )
    };

    ($key:expr, Choice, Flags, $type_:ident, $default:expr, $($alternative:expr),+ $(,)?) => {
        $crate::spa::pod::property!(
            $key,
            $crate::spa::pod::Value::Choice($crate::spa::pod::ChoiceValue::$type_(
                $crate::spa::utils::Choice(
                    $crate::spa::utils::ChoiceFlags::empty(),
                    $crate::spa::utils::ChoiceEnum::Flags {
                        default: $default,
                        flags: [ $( $alternative, )+ ].to_vec()
                    }
                )
            ))
        )
    };

    ($key:expr, Choice, Step, $type_:ident, $default:expr, $min:expr, $max:expr, $step:expr) => {
        $crate::spa::pod::property!(
            $key,
            $crate::spa::pod::Value::Choice($crate::spa::pod::ChoiceValue::$type_(
                $crate::spa::utils::Choice(
                    $crate::spa::utils::ChoiceFlags::empty(),
                    $crate::spa::utils::ChoiceEnum::Step {
                        default: $default,
                        min: $min,
                        max: $max,
                        step: $step,
                    }
                )
            ))
        )
    };

    ($key:expr, Choice, Range, $type_:ident, $default:expr, $min:expr, $max:expr) => {
        $crate::spa::pod::property!(
            $key,
            $crate::spa::pod::Value::Choice($crate::spa::pod::ChoiceValue::$type_(
                $crate::spa::utils::Choice(
                    $crate::spa::utils::ChoiceFlags::empty(),
                    $crate::spa::utils::ChoiceEnum::Range {
                        default: $default,
                        min: $min,
                        max: $max,
                    }
                )
            ))
        )
    };
}
#[doc(inline)]
pub use __property__ as property;
