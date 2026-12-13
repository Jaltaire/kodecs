//! Test support, enabled by the `fuzz` feature: the fuzz target body and its seeds.
//!
//! `spa_pod` decodes a stream of SPA POD frames, as PipeWire hands a client format and buffer
//! parameters, through both decoders: the owned [`PodDeserializer`] and the borrowed [`Pod`] view
//! the format parsers read. It checks that every decoded value round-trips through
//! [`PodSerializer`], that both decoders agree, that decoding ignores the input's alignment, and
//! that heap use stays linear in the input.
//!
//! The body lives here rather than in `fuzz/fuzz_targets/` so the tests replay it on stable, and
//! so it can reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for the
//! workflow.

use crate::spa::{
	param::{
		ParamType,
		audio::{AudioFormat, AudioInfoRaw},
		format::{FormatProperties as F, MediaSubtype, MediaType},
		format_utils,
		video::{VideoFormat, VideoInfoRaw},
	},
	pod::{
		ChoiceValue, Object, Pod, PodProp, Property, PropertyFlags, Value, ValueArray, deserialize::PodDeserializer,
		serialize::PodSerializer,
	},
	sys,
	utils::{Choice, ChoiceEnum, ChoiceFlags, Fd, Fraction, Id, Rectangle, SpaTypes},
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// One fuzz target body: it returns whether the input decoded.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("spa_pod", spa_pod)];

/// The most heap either decoder may hold per input byte.
///
/// A property spends at least 16 input bytes (its key, flags, and frame header) on one
/// [`PodProp`] and one [`Property`], each in a vector that may double its capacity. A leaf
/// holds its decoded elements, at most the size of their encoding, in a vector that may double,
/// plus a copy of a choice's alternatives, and small vectors round up to four elements.
const HEAP_PER_BYTE: usize = (size_of::<PodProp<'static>>() + size_of::<Property>()) / 8 + 4;

/// A stream of SPA POD frames, decoded by both decoders at the alignment the first byte picks.
///
/// The first byte's low three bits offset a second copy of the frames from an eight-byte
/// boundary; the rest is the frames. Returns whether either decoder accepted the first frame.
/// Measures heap only when the binary registers [`Counting`] as its global allocator; this crate's
/// tests and the `fuzz/` target do.
pub fn spa_pod(data: &[u8]) -> bool {
	let Some((&selector, frames)) = data.split_first() else {
		return false;
	};
	// Two copies in one buffer: one on an eight-byte boundary, the other `offset` bytes past one.
	let offset = usize::from(selector & 7);
	let n = frames.len();
	let mut storage = vec![0; 2 * n + 24];
	let first = storage.as_ptr().align_offset(8);
	let second = first + n.next_multiple_of(8) + offset;
	storage[first..][..n].copy_from_slice(frames);
	storage[second..][..n].copy_from_slice(frames);
	let mut aligned = &storage[first..][..n];
	let mut shifted = &storage[second..][..n];

	let mut accepted = None;
	while !aligned.is_empty() {
		let (owned, peak) = measure(|| PodDeserializer::deserialize_any_from(aligned));
		assert!(
			peak <= HEAP_PER_BYTE * aligned.len(),
			"decoding {} bytes held {peak} bytes of heap",
			aligned.len()
		);

		// Every word is read by value, so the address cannot change the result.
		match (&owned, PodDeserializer::deserialize_any_from(shifted)) {
			(Ok((tail, value)), Ok((shifted_tail, shifted_value))) => {
				assert_eq!(tail.len(), shifted_tail.len(), "the offset changed the frame length");
				assert_eq!(encode(value), encode(&shifted_value), "the offset changed the value");
			}
			(Err(_), Err(_)) => {}
			(owned, shifted) => panic!("the offset changed the result: {owned:?} became {shifted:?}"),
		}

		let pod = Pod::from_bytes(aligned);
		if offset != 0 {
			assert!(Pod::from_bytes(shifted).is_none(), "a misaligned frame was borrowed");
		}
		let viewed = pod.is_some_and(|pod| view(pod, owned.as_ref().ok().map(|(_, value)| value)));
		accepted.get_or_insert(owned.is_ok() || viewed);

		let Ok((tail, value)) = owned else {
			break;
		};
		let consumed = aligned.len() - tail.len();
		assert!(
			consumed >= 8 && consumed.is_multiple_of(8),
			"a frame consumed {consumed} bytes"
		);
		let pod = pod.expect("a decoded frame was not borrowed");
		assert_eq!(pod.as_bytes().len(), consumed, "the borrowed frame has another length");

		// The value re-encodes no larger than its frame: decoding drops padding contents, surplus
		// choice values, and non-canonical booleans, and invents nothing.
		let encoded = encode(&value);
		assert!(
			encoded.len() <= consumed,
			"a {consumed}-byte frame re-encoded as {} bytes",
			encoded.len()
		);
		let (rest, again) = PodDeserializer::deserialize_any_from(&encoded).expect("a re-encoded value did not decode");
		assert!(rest.is_empty(), "a re-encoded value left {} bytes", rest.len());
		assert_eq!(encode(&again), encoded, "a value changed through a round trip");

		aligned = tail;
		shifted = &shifted[consumed..];
	}
	accepted.unwrap_or(false)
}

/// Check the borrowed view of `pod` against `value`, its owned decoding when that succeeded, and
/// run the format parsers over it. Returns whether the view read it as an object.
fn view(pod: &Pod, value: Option<&Value>) -> bool {
	// SAFETY: `from_bytes` borrowed an eight-byte-aligned, complete padded frame, which stays
	// borrowed and unmodified for the reborrow's lifetime.
	let raw = unsafe { Pod::from_raw(pod.as_raw_ptr()) };
	assert_eq!(
		raw.as_bytes(),
		pod.as_bytes(),
		"the raw pointer addresses another frame"
	);

	let (object, peak) = measure(|| pod.as_object());
	assert!(
		peak <= HEAP_PER_BYTE * pod.as_bytes().len(),
		"viewing {} bytes held {peak} bytes of heap",
		pod.as_bytes().len()
	);
	match (value, &object) {
		(Some(Value::Object(owned)), Ok(object)) => {
			assert_eq!(
				(object.type_, object.id),
				(owned.type_, owned.id),
				"the view read another header"
			);
			assert_eq!(
				object.properties.len(),
				owned.properties.len(),
				"the view read another property count"
			);
			for (borrowed, owned) in object.properties.iter().zip(&owned.properties) {
				assert_eq!(
					(borrowed.key, borrowed.flags()),
					(owned.key, owned.flags),
					"the view read another property header"
				);
				let value = borrowed.value().expect("the view refused a property the decoder read");
				assert_eq!(encode(&value), encode(&owned.value), "the view read another value");
				// The format parsers read a fixed choice as its default, and anything else whole.
				let fixed = borrowed
					.fixed_value()
					.expect("the view refused to fix a property the decoder read");
				let expected = fixed_default(&owned.value).unwrap_or_else(|| owned.value.clone());
				assert_eq!(encode(&fixed), encode(&expected), "the view fixed another value");
			}
		}
		(Some(Value::Object(_)), Err(error)) => panic!("the view refused an object the decoder read: {error}"),
		(Some(_), Ok(_)) => panic!("the view read a non-object frame as an object"),
		(Some(_), Err(_)) | (None, _) => {}
	}

	// Their results are checked by unit tests; here they only must not panic on hostile frames.
	let _ = format_utils::parse_format(pod);
	let _ = VideoInfoRaw::new().parse(pod);
	let _ = AudioInfoRaw::new().parse(pod);
	if let Ok(object) = &object {
		for property in &object.properties {
			let _ = property.fixed_value();
		}
	}
	object.is_ok()
}

/// The value a fixed (`None`) choice stands for, or `None` when `value` is not one.
fn fixed_default(value: &Value) -> Option<Value> {
	let Value::Choice(choice) = value else {
		return None;
	};
	Some(match choice {
		ChoiceValue::Bool(Choice(_, ChoiceEnum::None(v))) => Value::Bool(*v),
		ChoiceValue::Int(Choice(_, ChoiceEnum::None(v))) => Value::Int(*v),
		ChoiceValue::Long(Choice(_, ChoiceEnum::None(v))) => Value::Long(*v),
		ChoiceValue::Float(Choice(_, ChoiceEnum::None(v))) => Value::Float(*v),
		ChoiceValue::Double(Choice(_, ChoiceEnum::None(v))) => Value::Double(*v),
		ChoiceValue::Id(Choice(_, ChoiceEnum::None(v))) => Value::Id(*v),
		ChoiceValue::Rectangle(Choice(_, ChoiceEnum::None(v))) => Value::Rectangle(*v),
		ChoiceValue::Fraction(Choice(_, ChoiceEnum::None(v))) => Value::Fraction(*v),
		ChoiceValue::Fd(Choice(_, ChoiceEnum::None(v))) => Value::Fd(*v),
		_ => return None,
	})
}

/// Serialize a value the decoder produced, which must always succeed.
///
/// Comparing encodings rather than values keeps NaN payloads comparable.
fn encode(value: &Value) -> Vec<u8> {
	let (bytes, written) = PodSerializer::serialize(Vec::new(), value).expect("a decoded value did not serialize");
	assert_eq!(written, bytes.len() as u64, "the serializer miscounted");
	bytes
}

thread_local! {
	static USAGE: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// A global allocator that forwards to [`System`] and tracks the live and peak bytes of threads
/// measuring a decoder.
pub struct Counting;

// All memory operations still use System. Const TLS keeps accounting from allocating
// recursively and isolates concurrent tests on other threads.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		// SAFETY: forwarded unchanged; the caller upholds `alloc`'s contract.
		let ptr = unsafe { System.alloc(layout) };
		if !ptr.is_null() {
			let _ = USAGE.try_with(|usage| {
				if let Some((live, peak)) = usage.get() {
					let live = live + layout.size();
					usage.set(Some((live, peak.max(live))));
				}
			});
		}
		ptr
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		let _ = USAGE.try_with(|usage| {
			if let Some((live, peak)) = usage.get() {
				usage.set(Some((live.saturating_sub(layout.size()), peak)));
			}
		});
		// SAFETY: forwarded unchanged; `ptr` came from `System.alloc` above with this layout.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Run `run`, returning the peak heap it held on this thread. Not reentrant.
fn measure<T>(run: impl FnOnce() -> T) -> (T, usize) {
	USAGE.with(|usage| usage.set(Some((0, 0))));
	let result = run();
	let peak = USAGE.with(|usage| usage.replace(None)).map_or(0, |(_, peak)| peak);
	(result, peak)
}

/// One input to start a target from.
pub struct Seed {
	/// The target it feeds, a key of [`TARGETS`].
	pub target: &'static str,
	/// The input, selector byte included.
	pub data: Vec<u8>,
}

/// The starting corpus: every leaf type at every padding length, arrays and choices of every
/// element type, an object holding all of them, and the video and audio formats PipeWire
/// negotiates, each in its own frame and then all as one stream at every alignment.
pub fn seeds() -> Vec<Seed> {
	let frames: Vec<_> = values().iter().map(encode).collect();
	let stream = frames.concat();
	let single = frames.into_iter().map(|frame| [vec![0], frame].concat());
	let streams = (0..8).map(|offset| [vec![offset], stream.clone()].concat());
	single
		.chain(streams)
		.map(|data| Seed {
			target: "spa_pod",
			data,
		})
		.collect()
}

/// The values [`seeds`] encodes.
fn values() -> Vec<Value> {
	let flags = ChoiceFlags::from_bits_retain(0);
	let rect = |width, height| Rectangle { width, height };
	let frac = |num, denom| Fraction { num, denom };

	let mut leaves = vec![
		Value::None,
		Value::Bool(true),
		Value::Id(Id(sys::SPA_VIDEO_FORMAT_BGRx)),
		Value::Int(-7),
		Value::Long(i64::MIN),
		Value::Float(f32::NAN),
		Value::Double(-0.0),
		Value::Rectangle(rect(1920, 1080)),
		Value::Fraction(frac(30000, 1001)),
		Value::Fd(Fd(3)),
	];
	// Every length mod eight, so the fuzzer starts from every padding width.
	for n in 0..8 {
		leaves.push(Value::String("abcdefg"[..n].to_owned()));
		leaves.push(Value::Bytes(vec![0xa5; n]));
	}
	let arrays = [
		ValueArray::Bool(vec![true, false, true]),
		ValueArray::Id(vec![Id(sys::SPA_AUDIO_CHANNEL_FL), Id(sys::SPA_AUDIO_CHANNEL_FR)]),
		ValueArray::Int(vec![]),
		ValueArray::Int(vec![1, 2, 3]),
		ValueArray::Long(vec![0, 0x0100_0000_0000_0002]),
		ValueArray::Float(vec![0.5]),
		ValueArray::Double(vec![1.0, f64::INFINITY]),
		ValueArray::Rectangle(vec![rect(640, 480)]),
		ValueArray::Fraction(vec![frac(1, 1), frac(60, 1)]),
		ValueArray::Fd(vec![Fd(-1)]),
	];
	let choices = [
		ChoiceValue::Bool(Choice(
			flags,
			ChoiceEnum::Enum {
				default: true,
				alternatives: vec![true, false],
			},
		)),
		ChoiceValue::Int(Choice(
			flags,
			ChoiceEnum::Range {
				default: 48000,
				min: 1,
				max: i32::MAX,
			},
		)),
		ChoiceValue::Long(Choice(
			flags,
			ChoiceEnum::Enum {
				default: 0,
				alternatives: vec![0, 0x0100_0000_0000_0002],
			},
		)),
		ChoiceValue::Float(Choice(
			flags,
			ChoiceEnum::Step {
				default: 1.0,
				min: 0.0,
				max: 2.0,
				step: 0.25,
			},
		)),
		ChoiceValue::Double(Choice(flags, ChoiceEnum::None(0.5))),
		ChoiceValue::Id(Choice(flags, ChoiceEnum::None(Id(sys::SPA_VIDEO_FORMAT_RGBA)))),
		ChoiceValue::Id(Choice(
			flags,
			ChoiceEnum::Enum {
				default: Id(sys::SPA_VIDEO_FORMAT_BGRx),
				alternatives: vec![Id(sys::SPA_VIDEO_FORMAT_RGBA)],
			},
		)),
		ChoiceValue::Rectangle(Choice(
			flags,
			ChoiceEnum::Range {
				default: rect(320, 240),
				min: rect(1, 1),
				max: rect(4096, 4096),
			},
		)),
		ChoiceValue::Fraction(Choice(
			flags,
			ChoiceEnum::Range {
				default: frac(30, 1),
				min: frac(0, 1),
				max: frac(1000, 1),
			},
		)),
		ChoiceValue::Fd(Choice(
			flags,
			ChoiceEnum::Flags {
				default: Fd(1),
				flags: vec![Fd(2), Fd(4)],
			},
		)),
	];

	let mut values: Vec<_> = leaves.clone();
	values.extend(arrays.iter().cloned().map(Value::ValueArray));
	values.extend(choices.iter().cloned().map(Value::Choice));

	// One object holding every leaf, array, and choice, keyed by position, with every flag set.
	let properties = values
		.iter()
		.zip(0..)
		.map(|(value, key)| Property {
			key,
			flags: PropertyFlags::from_bits_retain(key),
			value: value.clone(),
		})
		.collect();
	values.push(Value::Object(Object {
		type_: SpaTypes::ObjectParamProps.as_raw(),
		id: ParamType::Props.as_raw(),
		properties,
	}));
	values.push(Value::Object(Object {
		type_: SpaTypes::ObjectParamFormat.as_raw(),
		id: ParamType::EnumFormat.as_raw(),
		properties: vec![],
	}));

	let video = Value::Object(Object {
		type_: SpaTypes::ObjectParamFormat.as_raw(),
		id: ParamType::Format.as_raw(),
		properties: vec![
			Property::new(F::MediaType.as_raw(), Value::Id(Id(MediaType::Video.as_raw()))),
			Property::new(F::MediaSubtype.as_raw(), Value::Id(Id(MediaSubtype::Raw.as_raw()))),
			Property::new(F::VideoFormat.as_raw(), Value::Id(Id(VideoFormat::BGRx.as_raw()))),
			Property {
				key: F::VideoModifier.as_raw(),
				flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
				value: Value::Choice(choices[2].clone()),
			},
			Property::new(F::VideoSize.as_raw(), Value::Choice(choices[7].clone())),
			Property::new(F::VideoFramerate.as_raw(), Value::Fraction(frac(30, 1))),
		],
	});
	values.push(video);

	let mut audio = AudioInfoRaw::new();
	audio.set_format(AudioFormat::F32LE);
	audio.set_rate(48000);
	audio.set_channels(2);
	let mut positions = audio.position();
	positions[..2].copy_from_slice(&[sys::SPA_AUDIO_CHANNEL_FL, sys::SPA_AUDIO_CHANNEL_FR]);
	audio.set_position(positions);
	let audio = Value::Object(Object {
		type_: SpaTypes::ObjectParamFormat.as_raw(),
		id: ParamType::EnumFormat.as_raw(),
		properties: audio.into(),
	});
	values.push(audio);
	values
}

#[cfg(test)]
mod test;
