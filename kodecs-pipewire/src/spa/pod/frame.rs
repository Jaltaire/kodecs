use super::{PropertyFlags, Value, deserialize::leaf};
use crate::spa::{
	sys,
	utils::{Fd, Fraction, Id, Rectangle},
};
use std::io::{Error, ErrorKind, Result};

pub(super) fn invalid() -> Error {
	ErrorKind::InvalidData.into()
}

/// A borrowed SPA frame, including its eight-byte header and trailing padding.
#[repr(transparent)]
pub struct Pod([u8]);

impl Pod {
	/// Borrow the first complete frame at an eight-byte-aligned address.
	pub fn from_bytes(bytes: &[u8]) -> Option<&Self> {
		let (_, _, rest) = split(bytes).ok()?;
		if bytes.as_ptr().align_offset(8) != 0 {
			return None;
		}
		let frame = bytes.get(..bytes.len().checked_sub(rest.len())?)?;
		// Pod is transparent over the whole frame, including its padding.
		Some(unsafe { &*(frame as *const [u8] as *const Pod) })
	}
	/// Borrow a complete padded POD from a C pointer.
	///
	/// # Safety
	/// The eight-byte-aligned pointer must address the entire padded frame,
	/// initialized and immutable for the returned lifetime.
	pub unsafe fn from_raw<'a>(ptr: *const sys::spa_pod) -> &'a Self {
		let size = unsafe { (*ptr).size } as usize;
		// Only a 32-bit target can overflow, where no frame that large fits in memory.
		#[expect(clippy::expect_used, reason = "the safety contract rules it out")]
		let len = size
			.checked_add(size_of::<sys::spa_pod>())
			.and_then(|n| n.checked_next_multiple_of(8))
			.expect("invalid SPA frame size");
		let bytes = unsafe { std::slice::from_raw_parts(ptr.cast(), len) };
		unsafe { &*(bytes as *const [u8] as *const Pod) }
	}
	/// Borrow the header, payload and trailing padding.
	pub fn as_bytes(&self) -> &[u8] {
		&self.0
	}
	/// Return the borrowed frame address for C calls. Do not mutate or free it.
	pub fn as_raw_ptr(&self) -> *mut sys::spa_pod {
		self.0.as_ptr().cast_mut().cast()
	}
	/// Read the object header and property frames without decoding their values.
	/// Returns `InvalidData` for a non-object or incomplete framing.
	pub fn as_object(&self) -> Result<PodObject<'_>> {
		let (kind, body, _) = split(self.as_bytes())?;
		if kind != sys::SPA_TYPE_Object {
			return Err(invalid());
		}
		PodObject::parse(body)
	}
}

/// A format object whose property values borrow their padded frames.
pub struct PodObject<'a> {
	/// SPA object type ID defining the property keys.
	pub type_: u32,
	/// Object ID, such as the parameter ID for a format.
	pub id: u32,
	/// Properties in wire order, including duplicates.
	pub properties: Vec<PodProp<'a>>,
}
impl<'a> PodObject<'a> {
	pub(super) fn parse(mut body: &'a [u8]) -> Result<Self> {
		let type_ = word(&mut body)?;
		let id = word(&mut body)?;
		let mut properties = Vec::new();
		while !body.is_empty() {
			let key = word(&mut body)?;
			let flags = PropertyFlags::from_bits_retain(word(&mut body)?);
			let (kind, data, tail) = split(body)?;
			properties.push(PodProp { key, flags, kind, data });
			body = tail;
		}
		Ok(Self { type_, id, properties })
	}
	/// Borrow the first property with this key, or `None` if absent.
	pub fn find_prop(&self, id: Id) -> Option<&PodProp<'a>> {
		self.properties.iter().find(|p| p.key == id.0)
	}
}
/// A property header and its length-checked body.
pub struct PodProp<'a> {
	/// Property key in the enclosing object’s namespace.
	pub key: u32,
	flags: PropertyFlags,
	kind: u32,
	data: &'a [u8],
}
impl PodProp<'_> {
	/// Property attributes, including unknown bits.
	pub fn flags(&self) -> PropertyFlags {
		self.flags
	}
	/// Decode the property, returning `InvalidData` for a malformed or unsupported value.
	pub fn value(&self) -> Result<Value> {
		leaf(self.kind, self.data)
	}
	/// Decode a negotiated value after peeling off SPA's fixed-choice wrapper.
	pub(crate) fn fixed_value(&self) -> Result<Value> {
		if self.kind != sys::SPA_TYPE_Choice {
			return self.value();
		}
		let mut body = self.data;
		if word(&mut body)? != sys::SPA_CHOICE_None {
			return self.value();
		}
		let _flags = word(&mut body)?;
		let width = word(&mut body)? as usize;
		let kind = word(&mut body)?;
		leaf(kind, body.get(..width).ok_or_else(invalid)?)
	}
}

pub(super) fn word(input: &mut &[u8]) -> Result<u32> {
	let (bytes, rest) = input.split_first_chunk().ok_or_else(invalid)?;
	*input = rest;
	Ok(u32::from_ne_bytes(*bytes))
}

pub(super) fn split(mut input: &[u8]) -> Result<(u32, &[u8], &[u8])> {
	let len = word(&mut input)? as usize;
	let kind = word(&mut input)?;
	let (body, rest) = input.split_at_checked(len).ok_or_else(invalid)?;
	let rest = rest.get((len.wrapping_neg() & 7)..).ok_or_else(invalid)?;
	Ok((kind, body, rest))
}

/// Fixed-width values that SPA can place in an array or choice.
///
/// Sealed: only this crate's scalar and pair types implement it.
///
/// ```compile_fail
/// #[derive(Clone, Copy)]
/// struct Outside;
/// impl kodecs_pipewire::spa::pod::CanonicalFixedSizedPod for Outside {
///     const TYPE: u32 = 0;
///     const SIZE: usize = 0;
/// }
/// ```
///
/// Its element codec stays internal, even behind a generic bound:
///
/// ```compile_fail
/// fn encode<T: kodecs_pipewire::spa::pod::CanonicalFixedSizedPod>(value: T, out: &mut Vec<u8>) {
///     value.encode(out);
/// }
/// ```
pub trait CanonicalFixedSizedPod: Copy + Sealed {
	/// SPA type ID shared by the elements.
	const TYPE: u32;
	/// Encoded bytes per element, excluding headers and padding.
	const SIZE: usize;
}

/// Unnameable outside the crate, so outside types cannot implement [`CanonicalFixedSizedPod`].
pub trait Sealed {}

/// Element body codec, kept off [`CanonicalFixedSizedPod`] so generic callers cannot reach it.
pub(super) trait Codec: Sized {
	/// Append one element body without a header or padding.
	fn encode(self, out: &mut Vec<u8>);
	/// Decode one element body, returning an error for invalid input.
	fn decode(input: &[u8]) -> Result<Self>;
}

macro_rules! scalar {
	($ty:ty, $kind:ident, $raw:ty, $pack:expr, $unpack:expr) => {
		impl CanonicalFixedSizedPod for $ty {
			const TYPE: u32 = sys::$kind;
			const SIZE: usize = size_of::<$raw>();
		}
		impl Sealed for $ty {}
		impl Codec for $ty {
			fn encode(self, out: &mut Vec<u8>) {
				let raw: $raw = ($pack)(self);
				out.extend(raw.to_ne_bytes());
			}
			fn decode(input: &[u8]) -> Result<Self> {
				let raw = <$raw>::from_ne_bytes(input.try_into().map_err(|_| invalid())?);
				Ok(($unpack)(raw))
			}
		}
	};
}
scalar!(i32, SPA_TYPE_Int, i32, |x| x, |x| x);
scalar!(i64, SPA_TYPE_Long, i64, |x| x, |x| x);
scalar!(Id, SPA_TYPE_Id, u32, |x: Id| x.0, Id);
scalar!(Fd, SPA_TYPE_Fd, i64, |x: Fd| x.0, Fd);
scalar!(bool, SPA_TYPE_Bool, i32, i32::from, |x| x != 0);
scalar!(f32, SPA_TYPE_Float, f32, |x| x, |x| x);
scalar!(f64, SPA_TYPE_Double, f64, |x| x, |x| x);
macro_rules! pair {
	($ty:ident,$kind:ident,$a:ident,$b:ident) => {
		impl CanonicalFixedSizedPod for $ty {
			const TYPE: u32 = sys::$kind;
			const SIZE: usize = 8;
		}
		impl Sealed for $ty {}
		impl Codec for $ty {
			fn encode(self, out: &mut Vec<u8>) {
				out.extend(self.$a.to_ne_bytes());
				out.extend(self.$b.to_ne_bytes());
			}
			fn decode(mut input: &[u8]) -> Result<Self> {
				if input.len() != 8 {
					return Err(invalid());
				}
				Ok(Self {
					$a: word(&mut input)?,
					$b: word(&mut input)?,
				})
			}
		}
	};
}
pair!(Rectangle, SPA_TYPE_Rectangle, width, height);
pair!(Fraction, SPA_TYPE_Fraction, num, denom);
