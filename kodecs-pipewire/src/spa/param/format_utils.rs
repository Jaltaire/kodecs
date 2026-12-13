//! Read the properties of a negotiated SPA format.
use super::{
	audio::{AudioInfoRaw, MAX_CHANNELS},
	format::{MediaSubtype, MediaType},
	video::VideoInfoRaw,
};
use crate::spa::{
	pod::{Pod, PodObject, PropertyFlags, Value, ValueArray},
	sys,
	utils::{
		Id,
		result::{Error, SpaSuccess},
	},
};

fn invalid() -> Error {
	Error::new(22)
}
fn object(pod: &Pod) -> Result<PodObject<'_>, Error> {
	let obj = pod.as_object().map_err(|_| invalid())?;
	if obj.type_ != sys::SPA_TYPE_OBJECT_Format {
		return Err(invalid());
	}
	Ok(obj)
}
/// Read the media type and subtype IDs without validating media-specific properties.
/// Returns `EINVAL` for a malformed object, a non-format POD or missing or undecodable IDs.
pub fn parse_format(format: &Pod) -> Result<(MediaType, MediaSubtype), Error> {
	let o = object(format)?;
	let id = |key| match o
		.find_prop(Id(key))
		.ok_or_else(invalid)?
		.fixed_value()
		.map_err(|_| invalid())?
	{
		Value::Id(Id(v)) => Ok(v),
		_ => Err(invalid()),
	};
	Ok((
		MediaType(id(sys::SPA_FORMAT_mediaType)?),
		MediaSubtype(id(sys::SPA_FORMAT_mediaSubtype)?),
	))
}

pub(super) fn video(pod: &Pod, info: &mut VideoInfoRaw) -> Result<SpaSuccess, Error> {
	let mut raw = info.as_raw();
	raw.flags = 0;
	for p in object(pod)?.properties {
		if p.key == sys::SPA_FORMAT_VIDEO_modifier {
			raw.flags |= sys::SPA_VIDEO_FLAG_MODIFIER;
			if p.flags().contains(PropertyFlags::DONT_FIXATE) {
				raw.flags |= sys::SPA_VIDEO_FLAG_MODIFIER_FIXATION_REQUIRED;
			}
		}
		if !(sys::SPA_FORMAT_VIDEO_format..=sys::SPA_FORMAT_VIDEO_colorPrimaries).contains(&p.key) {
			continue;
		}
		match (p.key, p.fixed_value().map_err(|_| invalid())?) {
			(sys::SPA_FORMAT_VIDEO_format, Value::Id(Id(v))) => raw.format = v,
			(sys::SPA_FORMAT_VIDEO_modifier, Value::Long(v)) => raw.modifier = v as u64,
			(sys::SPA_FORMAT_VIDEO_size, Value::Rectangle(v)) => raw.size = v,
			(sys::SPA_FORMAT_VIDEO_framerate, Value::Fraction(v)) => raw.framerate = v,
			(sys::SPA_FORMAT_VIDEO_maxFramerate, Value::Fraction(v)) => raw.max_framerate = v,
			(sys::SPA_FORMAT_VIDEO_views, Value::Int(v)) => raw.views = v as u32,
			(sys::SPA_FORMAT_VIDEO_interlaceMode, Value::Id(Id(v))) => raw.interlace_mode = v,
			(sys::SPA_FORMAT_VIDEO_pixelAspectRatio, Value::Fraction(v)) => raw.pixel_aspect_ratio = v,
			(sys::SPA_FORMAT_VIDEO_multiviewMode, Value::Id(Id(v))) => raw.multiview_mode = v as i32,
			(sys::SPA_FORMAT_VIDEO_multiviewFlags, Value::Id(Id(v))) => raw.multiview_flags = v,
			(sys::SPA_FORMAT_VIDEO_chromaSite, Value::Id(Id(v))) => raw.chroma_site = v,
			(sys::SPA_FORMAT_VIDEO_colorRange, Value::Id(Id(v))) => raw.color_range = v,
			(sys::SPA_FORMAT_VIDEO_colorMatrix, Value::Id(Id(v))) => raw.color_matrix = v,
			(sys::SPA_FORMAT_VIDEO_transferFunction, Value::Id(Id(v))) => raw.transfer_function = v,
			(sys::SPA_FORMAT_VIDEO_colorPrimaries, Value::Id(Id(v))) => raw.color_primaries = v,
			_ => {}
		}
	}
	*info = VideoInfoRaw::from_raw(raw);
	Ok(SpaSuccess::Sync(0))
}
pub(super) fn audio(pod: &Pod, info: &mut AudioInfoRaw) -> Result<SpaSuccess, Error> {
	let mut raw = info.as_raw();
	let mut positions = None;
	for p in object(pod)?.properties {
		if !(sys::SPA_FORMAT_AUDIO_format..=sys::SPA_FORMAT_AUDIO_position).contains(&p.key) {
			continue;
		}
		match (p.key, p.fixed_value().map_err(|_| invalid())?) {
			(sys::SPA_FORMAT_AUDIO_format, Value::Id(Id(v))) => raw.format = v,
			(sys::SPA_FORMAT_AUDIO_rate, Value::Int(v)) => raw.rate = v.try_into().map_err(|_| invalid())?,
			(sys::SPA_FORMAT_AUDIO_channels, Value::Int(v)) => raw.channels = v.try_into().map_err(|_| invalid())?,
			(sys::SPA_FORMAT_AUDIO_position, Value::ValueArray(ValueArray::Id(v))) => positions = Some(v),
			_ => {}
		}
	}
	if raw.channels as usize > MAX_CHANNELS {
		return Err(invalid());
	}
	raw.position.fill(0);
	raw.flags = 1;
	if let Some(pos) = positions.filter(|v| v.len() == raw.channels as usize) {
		raw.flags = 0;
		for (slot, Id(id)) in raw.position.iter_mut().zip(pos) {
			*slot = id;
		}
	}
	*info = AudioInfoRaw::from_raw(raw);
	Ok(SpaSuccess::Sync(0))
}
