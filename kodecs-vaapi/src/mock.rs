//! A fake libva driver, so what the crate does around libva is tested without a GPU.
//!
//! Besides standing in for the driver, it checks the crate's side of libva's contract as a
//! driver relies on it: every config, context, surface, buffer, and image named in a call is
//! one this display made and has not destroyed, a decoded picture's parameters name only
//! surfaces holding decoded pictures, slices fit the data they describe, and nothing is left
//! alive when the display terminates.

use std::collections::HashMap;
use std::os::fd::IntoRawFd;
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::api::VaApi;
use crate::bindings::{
	VABufferID, VABufferType, VACodedBufferSegment, VAConfigAttrib, VAConfigID, VAContextID,
	VADRMPRIMESurfaceDescriptor, VADisplay, VAEntrypoint, VAImage, VAImageFormat, VAImageID,
	VAPictureParameterBufferH264, VAPictureParameterBufferHEVC, VAProcPipelineParameterBuffer, VAProfile,
	VASliceParameterBufferH264, VASliceParameterBufferHEVC, VAStatus, VASurfaceAttrib, VASurfaceAttribType,
	VASurfaceID, VA_FOURCC_NV12, VA_INVALID_ID, VA_PICTURE_H264_INVALID, VA_PICTURE_HEVC_INVALID,
	VA_STATUS_ERROR_OPERATION_FAILED, VA_STATUS_SUCCESS, VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2,
};
use crate::codec::Codec;
use crate::Display;
#[cfg(test)]
use crate::{Config, Context};

/// Panics with the message unless a panic is already unwinding, which a second would abort.
macro_rules! ensure {
	($cond:expr, $($message:tt)+) => {
		if !$cond && !std::thread::panicking() {
			panic!($($message)+);
		}
	};
}

/// A libva call the fake saw, with the ID it made or was handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Call {
	Initialize,
	Terminate,
	CreateConfig(VAConfigID),
	DestroyConfig(VAConfigID),
	CreateContext(VAContextID),
	DestroyContext(VAContextID),
	CreateSurface(VASurfaceID),
	DestroySurface(VASurfaceID),
	CreateBuffer(VABufferID),
	DestroyBuffer(VABufferID),
	MapBuffer(VABufferID),
	UnmapBuffer(VABufferID),
}

/// A coded buffer segment the fake maps: `size` bytes at `data`, or a null `buf` when `data` is `None`.
pub(crate) struct Segment {
	pub(crate) status: u32,
	pub(crate) size: u32,
	pub(crate) data: Option<Vec<u8>>,
}

#[cfg(test)]
impl Segment {
	/// A segment holding `data`.
	pub(crate) fn new(status: u32, data: &[u8]) -> Self {
		Self {
			status,
			size: data.len().try_into().expect("a test segment fits a u32"),
			data: Some(data.to_vec()),
		}
	}
}

/// How the fake behaves, and what it saw.
#[derive(Default)]
pub(crate) struct State {
	/// The status `vaInitialize` returns.
	pub(crate) initialize: VAStatus,
	/// How many more surfaces `vaCreateSurfaces` makes before failing; unlimited when `None`.
	pub(crate) surfaces_left: Option<usize>,
	/// Whether `vaCreateBuffer` fails.
	pub(crate) fail_buffers: bool,
	/// Whether `vaMapBuffer` fails.
	pub(crate) fail_map: bool,
	/// Whether `vaDeriveImage` fails, so a read-back takes `vaCreateImage` and `vaGetImage`.
	pub(crate) fail_derive: bool,
	/// Surfaces the caller still holds an export of, which no picture may be decoded into.
	pub(crate) held: Vec<VASurfaceID>,
	/// The segments `vaMapBuffer` hands back, in order.
	pub(crate) coded: Vec<Segment>,
	/// The calls the fake saw, in order.
	pub(crate) calls: Vec<Call>,
	/// Every processing pipeline buffer created, as copied when it was.
	pub(crate) pipelines: Vec<VAProcPipelineParameterBuffer>,
	/// Every DRM PRIME descriptor a surface imported, as read when it was.
	pub(crate) imports: Vec<VADRMPRIMESurfaceDescriptor>,
	/// What the fake keeps for itself.
	pub(crate) own: Own,
}

/// What the fake keeps for itself, out of a test's reach.
#[derive(Default)]
pub(crate) struct Own {
	/// The chain the last `vaMapBuffer` handed out, kept in place until the next.
	mapped: Vec<VACodedBufferSegment>,
	next_id: u32,
	/// Every object made and not yet destroyed.
	live: Live,
	/// Whether `vaTerminate` ran.
	terminated: bool,
}

/// The objects a display has made and not destroyed, by ID.
#[derive(Default)]
struct Live {
	/// Each config's profile.
	configs: HashMap<VAConfigID, VAProfile::Type>,
	contexts: HashMap<VAContextID, ContextState>,
	surfaces: HashMap<VASurfaceID, SurfaceState>,
	buffers: HashMap<VABufferID, BufferState>,
	images: HashMap<VAImageID, ImageState>,
}

struct ContextState {
	config: VAConfigID,
	/// What the config decodes, when it is a decoder whose parameters the fake reads.
	codec: Option<Codec>,
	/// The coded picture size it was made for.
	size: (u32, u32),
	/// The picture begun and not yet ended.
	picture: Option<InFlight>,
}

/// A picture between `vaBeginPicture` and `vaEndPicture`.
struct InFlight {
	target: VASurfaceID,
	/// The buffers rendered into it, in order.
	rendered: Vec<VABufferID>,
}

struct SurfaceState {
	size: (u32, u32),
	/// Whether a picture or image has been written into it, so it has pixels to read.
	written: bool,
	/// Whether a picture ended into it since the last `vaSyncSurface`.
	pending: bool,
}

struct BufferState {
	context: VAContextID,
	contents: Contents,
}

/// What the fake read out of a buffer when it was created.
#[derive(Clone)]
enum Contents {
	PictureH264(Box<VAPictureParameterBufferH264>),
	PictureHevc(Box<VAPictureParameterBufferHEVC>),
	SliceH264(Vec<VASliceParameterBufferH264>),
	SliceHevc(Box<VASliceParameterBufferHEVC>),
	/// Slice data of this many bytes.
	SliceData(usize),
	Other,
}

struct ImageState {
	/// The buffer `vaMapBuffer` maps it through, destroyed with it.
	buffer: VABufferID,
	/// What it maps to; the heap block stays put as the state moves.
	data: Vec<u8>,
	width: u32,
	height: u32,
	mapped: bool,
}

impl State {
	fn id(&mut self) -> u32 {
		self.own.next_id += 1;
		self.own.next_id
	}

	/// How many surfaces are made and not yet destroyed.
	pub(crate) fn live_surfaces(&self) -> usize {
		self.own.live.surfaces.len()
	}

	/// Whether the display terminated, which it does once nothing refers to it.
	pub(crate) fn terminated(&self) -> bool {
		self.own.terminated
	}

	/// The live surface `id`, which a call is about to use.
	fn surface(&mut self, id: VASurfaceID, call: &str) -> Option<&mut SurfaceState> {
		let surface = self.own.live.surfaces.get_mut(&id);
		ensure!(surface.is_some(), "{call} on surface {id}, which is not live");
		surface
	}

	/// The live surface `id`, holding a finished picture a call is about to read.
	fn readable(&mut self, id: VASurfaceID, call: &str) -> Option<(u32, u32)> {
		let surface = self.surface(id, call)?;
		ensure!(surface.written, "{call} reads surface {id}, which holds no picture");
		ensure!(!surface.pending, "{call} reads surface {id} before syncing it");
		Some(surface.size)
	}

	/// Checks that `id`, named as a reference of a picture decoded into `target`, holds a
	/// finished picture of the same size.
	fn reference(&mut self, id: VASurfaceID, target: VASurfaceID, what: &str) {
		ensure!(id != target, "{what} names the surface {id} being decoded into");
		let target_size = self.own.live.surfaces.get(&target).map(|surface| surface.size);
		if let Some(size) = self.readable(id, what) {
			ensure!(
				Some(size) == target_size,
				"{what} names surface {id} of {size:?}, the picture is {target_size:?}"
			);
		}
	}

	/// Lays out an NV12 image of `width` by `height`, its rows padded as a driver's are.
	fn image(&mut self, width: u32, height: u32) -> VAImage {
		let (Ok(image_width), Ok(image_height)) = (u16::try_from(width), u16::try_from(height)) else {
			panic!("a {width}x{height} image is past what a VAImage describes");
		};
		let pitch = width.next_multiple_of(64);
		let rows = height.next_multiple_of(16);
		let size = pitch * rows * 3 / 2;
		let (image_id, buffer) = (self.id(), self.id());
		self.own.live.images.insert(
			image_id,
			ImageState {
				buffer,
				data: vec![0; size as usize],
				width,
				height,
				mapped: false,
			},
		);
		VAImage {
			image_id,
			format: nv12(),
			buf: buffer,
			width: image_width,
			height: image_height,
			data_size: size,
			num_planes: 2,
			pitches: [pitch, pitch, 0],
			offsets: [0, pitch * rows, 0],
			..Default::default()
		}
	}

	/// Checks the picture `context` just ended, as a driver would read it, and marks its target written.
	fn end(&mut self, context: VAContextID) {
		let Some(state) = self.own.live.contexts.get_mut(&context) else {
			ensure!(false, "vaEndPicture on context {context}, which is not live");
			return;
		};
		let Some(InFlight { target, rendered }) = state.picture.take() else {
			ensure!(false, "vaEndPicture on context {context} with no picture begun");
			return;
		};
		let (codec, size) = (state.codec, state.size);

		if codec.is_none() {
			return;
		}
		let buffers = &self.own.live.buffers;
		let contents: Vec<Contents> = rendered
			.iter()
			.filter_map(|id| buffers.get(id))
			.map(|buffer| buffer.contents.clone())
			.collect();
		let pictures: Vec<&Contents> = contents
			.iter()
			.filter(|contents| matches!(contents, Contents::PictureH264(_) | Contents::PictureHevc(_)))
			.collect();
		let slices: Vec<&Contents> = contents
			.iter()
			.filter(|contents| {
				matches!(
					contents,
					Contents::SliceH264(_) | Contents::SliceHevc(_) | Contents::SliceData(_)
				)
			})
			.collect();
		let [picture] = pictures[..] else {
			ensure!(false, "a picture rendered {} picture parameter buffers", pictures.len());
			return;
		};
		ensure!(!slices.is_empty(), "a picture rendered no slices");
		ensure!(
			slices.len().is_multiple_of(2),
			"a picture rendered slice parameters without their data"
		);

		let mut references = Vec::new();
		match picture {
			Contents::PictureH264(params) => {
				ensure!(
					params.CurrPic.picture_id == target,
					"the picture parameters name surface {}, the picture is decoded into {target}",
					params.CurrPic.picture_id
				);
				let coded = (
					(u32::from(params.picture_width_in_mbs_minus1) + 1) * 16,
					(u32::from(params.picture_height_in_mbs_minus1) + 1) * 16,
				);
				ensure!(
					coded == size,
					"the picture parameters are {coded:?}, the context {size:?}"
				);
				for reference in &params.ReferenceFrames {
					if reference.flags & VA_PICTURE_H264_INVALID == 0 {
						references.push(reference.picture_id);
						self.reference(reference.picture_id, target, "a reference frame");
					}
				}
			}
			Contents::PictureHevc(params) => {
				ensure!(
					params.CurrPic.picture_id == target,
					"the picture parameters name surface {}, the picture is decoded into {target}",
					params.CurrPic.picture_id
				);
				let coded = (
					u32::from(params.pic_width_in_luma_samples),
					u32::from(params.pic_height_in_luma_samples),
				);
				ensure!(
					coded == size,
					"the picture parameters are {coded:?}, the context {size:?}"
				);
				for reference in &params.ReferenceFrames {
					if reference.flags & VA_PICTURE_HEVC_INVALID == 0 {
						references.push(reference.picture_id);
						self.reference(reference.picture_id, target, "a reference frame");
					} else {
						references.push(VA_INVALID_ID);
					}
				}
			}
			_ => unreachable!("filtered to picture parameters"),
		}

		for pair in slices.chunks(2) {
			let [params, Contents::SliceData(len)] = pair else {
				ensure!(false, "slice parameters are not each followed by their data");
				continue;
			};
			match params {
				Contents::SliceH264(params) => {
					for slice in params {
						slice_fits(slice.slice_data_offset, slice.slice_data_size, *len);
						ensure!(
							u32::from(slice.slice_data_bit_offset).div_ceil(8) <= slice.slice_data_size,
							"a slice header of {} bits is longer than its {} bytes",
							slice.slice_data_bit_offset,
							slice.slice_data_size
						);
						for entry in slice.RefPicList0.iter().chain(&slice.RefPicList1) {
							// A non-existing frame, invented for a frame_num gap, has no surface.
							ensure!(
								entry.flags & VA_PICTURE_H264_INVALID != 0
									|| entry.picture_id == VA_INVALID_ID
									|| references.contains(&entry.picture_id),
								"a slice refers to surface {}, which the picture parameters do not",
								entry.picture_id
							);
						}
					}
				}
				Contents::SliceHevc(slice) => {
					slice_fits(slice.slice_data_offset, slice.slice_data_size, *len);
					ensure!(
						slice.slice_data_byte_offset <= slice.slice_data_size,
						"a slice header of {} bytes is longer than its {} bytes",
						slice.slice_data_byte_offset,
						slice.slice_data_size
					);
					for &index in slice.RefPicList.iter().flatten() {
						ensure!(
							index == 0xff
								|| references
									.get(usize::from(index))
									.is_some_and(|&id| id != VA_INVALID_ID),
							"a slice refers to reference frame {index}, which the picture parameters leave empty"
						);
					}
				}
				_ => ensure!(false, "slice data where its parameters belong"),
			}
		}

		if let Some(surface) = self.own.live.surfaces.get_mut(&target) {
			surface.written = true;
			surface.pending = true;
		}
	}
}

/// Checks that a slice of `size` bytes at `offset` lies in slice data of `len` bytes.
fn slice_fits(offset: u32, size: u32, len: usize) {
	let end = u64::from(offset) + u64::from(size);
	ensure!(
		end <= len as u64,
		"a slice of {size} bytes at {offset} overruns its {len} bytes of data"
	);
}

/// The one image format the fake offers.
fn nv12() -> VAImageFormat {
	VAImageFormat {
		fourcc: VA_FOURCC_NV12,
		bits_per_pixel: 12,
		..Default::default()
	}
}

/// The profiles the fake decodes, with the codec whose parameters it reads for each.
const PROFILES: [(VAProfile::Type, Codec); 4] = [
	(VAProfile::VAProfileH264ConstrainedBaseline, Codec::H264),
	(VAProfile::VAProfileH264Main, Codec::H264),
	(VAProfile::VAProfileH264High, Codec::H264),
	(VAProfile::VAProfileHEVCMain, Codec::H265),
];

/// A fake libva driver, for one display.
pub(crate) struct Mock(Mutex<State>);

impl Mock {
	/// Opens a [`Display`] over a fake starting as `state` says.
	pub(crate) fn open(state: State) -> (Display, Arc<Mock>) {
		let mock = Self::new(state);
		let display = Display::open_with(mock.clone(), Path::new("/dev/null")).expect("open a display over the fake");
		(display, mock)
	}

	/// Returns a fake starting as `state` says.
	pub(crate) fn new(state: State) -> Arc<Mock> {
		Arc::new(Self(Mutex::new(state)))
	}

	/// Locks the state, which a failed check panicking with it locked leaves as it was.
	pub(crate) fn state(&self) -> MutexGuard<'_, State> {
		self.0.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// Returns the calls seen so far, forgetting them.
	#[cfg(test)]
	pub(crate) fn take_calls(&self) -> Vec<Call> {
		std::mem::take(&mut self.state().calls)
	}

	/// Records `call`, after checking `dpy` is the display this fake opened, and returns the state.
	fn call(&self, dpy: VADisplay, call: Call) -> MutexGuard<'_, State> {
		let mut state = self.check(dpy);
		state.calls.push(call);
		state
	}

	/// Checks `dpy` is the display this fake opened, and returns the state.
	fn check(&self, dpy: VADisplay) -> MutexGuard<'_, State> {
		ensure!(dpy == self.handle(), "a call on a display the fake did not open");
		self.state()
	}

	fn handle(&self) -> VADisplay {
		std::ptr::from_ref(self).cast_mut().cast()
	}
}

/// Opens a fake display with a config and context on it, forgetting the calls that took.
///
/// The config comes first, so a caller binding the tuple in order drops the context before it.
#[cfg(test)]
pub(crate) fn context(state: State) -> (Config, std::rc::Rc<Context>, Arc<Mock>) {
	let (display, mock) = Mock::open(state);
	let config = display
		.create_config(vec![], VAProfile::VAProfileH264Main, VAEntrypoint::VAEntrypointEncSlice)
		.expect("create a config");
	let context = display
		.create_context::<()>(&config, 64, 64, None, true)
		.expect("create a context");
	mock.take_calls();
	(config, context, mock)
}

fn status(failed: bool) -> VAStatus {
	match failed {
		true => VA_STATUS_ERROR_OPERATION_FAILED as VAStatus,
		false => VA_STATUS_SUCCESS as VAStatus,
	}
}

/// Reads `num_elements` parameter structs of `size` bytes each from `data`, checking the size is `T`'s.
///
/// # Safety
///
/// `data` points at `num_elements` elements of `size` bytes, as libva's contract for `vaCreateBuffer` has it.
unsafe fn read<T>(data: *mut c_void, size: c_uint, num_elements: c_uint) -> Vec<T> {
	if size as usize != size_of::<T>() {
		ensure!(
			false,
			"a buffer of {size}-byte elements, where the parameters are {} bytes",
			size_of::<T>()
		);
		return Vec::new();
	}
	(0..num_elements as usize)
		// Safe because the caller has `data` hold `num_elements` elements, each `T`'s size as checked above.
		.map(|index| unsafe { data.cast::<T>().add(index).read_unaligned() })
		.collect()
}

/// Reads the one parameter struct at `data`, as [`read`] does.
///
/// # Safety
///
/// As for [`read`].
unsafe fn read_one<T>(data: *mut c_void, size: c_uint, num_elements: c_uint) -> Option<Box<T>> {
	ensure!(num_elements == 1, "{num_elements} parameter structs where one belongs");
	// Safe because the caller upholds `read`'s contract.
	unsafe { read(data, size, num_elements.min(1)) }.pop().map(Box::new)
}

impl VaApi for Mock {
	unsafe fn vaGetDisplayDRM(&self, _fd: c_int) -> VADisplay {
		self.handle()
	}

	unsafe fn vaInitialize(&self, dpy: VADisplay, _major: *mut c_int, _minor: *mut c_int) -> VAStatus {
		self.call(dpy, Call::Initialize).initialize
	}

	unsafe fn vaTerminate(&self, dpy: VADisplay) -> VAStatus {
		let mut state = self.call(dpy, Call::Terminate);
		let live = &state.own.live;
		let leaked = [
			("configs", live.configs.len()),
			("contexts", live.contexts.len()),
			("surfaces", live.surfaces.len()),
			("buffers", live.buffers.len()),
			("images", live.images.len()),
		];
		ensure!(
			leaked.iter().all(|&(_, count)| count == 0),
			"the display terminated with objects alive: {leaked:?}"
		);
		state.own.terminated = true;
		status(false)
	}

	unsafe fn vaCreateConfig(
		&self,
		dpy: VADisplay,
		profile: VAProfile::Type,
		_entrypoint: VAEntrypoint::Type,
		_attrib_list: *mut VAConfigAttrib,
		_num_attribs: c_int,
		config_id: *mut VAConfigID,
	) -> VAStatus {
		let mut state = self.check(dpy);
		let id = state.id();
		state.calls.push(Call::CreateConfig(id));
		state.own.live.configs.insert(id, profile);
		// Safe because libva's contract makes `config_id` writable.
		unsafe { config_id.write(id) };
		status(false)
	}

	unsafe fn vaDestroyConfig(&self, dpy: VADisplay, config_id: VAConfigID) -> VAStatus {
		let mut state = self.call(dpy, Call::DestroyConfig(config_id));
		let live = &mut state.own.live;
		ensure!(
			live.configs.remove(&config_id).is_some(),
			"vaDestroyConfig on config {config_id}, which is not live"
		);
		ensure!(
			live.contexts.values().all(|context| context.config != config_id),
			"config {config_id} destroyed before a context made from it"
		);
		status(false)
	}

	unsafe fn vaCreateSurfaces(
		&self,
		dpy: VADisplay,
		_format: c_uint,
		width: c_uint,
		height: c_uint,
		surfaces: *mut VASurfaceID,
		num_surfaces: c_uint,
		attrib_list: *mut VASurfaceAttrib,
		num_attribs: c_uint,
	) -> VAStatus {
		ensure!(num_surfaces == 1, "the crate makes surfaces one at a time");
		let attribs = match num_attribs {
			0 => &[][..],
			// Safe because libva's contract makes `num_attribs` attributes at `attrib_list` readable.
			_ => unsafe { std::slice::from_raw_parts(attrib_list, num_attribs as usize) },
		};
		let mut state = self.check(dpy);
		let memory_type = attribs
			.iter()
			.find(|attrib| attrib.type_ == VASurfaceAttribType::VASurfaceAttribMemoryType)
			// Safe because a memory type attribute carries its type in the integer field.
			.map(|attrib| unsafe { attrib.value.value.i } as u32);
		for attrib in attribs {
			if attrib.type_ == VASurfaceAttribType::VASurfaceAttribExternalBufferDescriptor {
				ensure!(
					memory_type == Some(VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2),
					"a descriptor imported as memory type {memory_type:#x?}"
				);
				// Safe because the memory type checked above makes the attribute point at a DRM
				// PRIME 2 descriptor, which libva's contract keeps readable during the call.
				let descriptor = unsafe { attrib.value.value.p.cast::<VADRMPRIMESurfaceDescriptor>().read() };
				state.imports.push(descriptor);
			}
		}
		match &mut state.surfaces_left {
			Some(0) => return status(true),
			Some(left) => *left -= 1,
			None => {}
		}
		let id = state.id();
		state.calls.push(Call::CreateSurface(id));
		state.own.live.surfaces.insert(
			id,
			SurfaceState {
				size: (width, height),
				written: false,
				pending: false,
			},
		);
		// Safe because libva's contract makes `num_surfaces` IDs at `surfaces` writable.
		unsafe { surfaces.write(id) };
		status(false)
	}

	unsafe fn vaDestroySurfaces(&self, dpy: VADisplay, surfaces: *mut VASurfaceID, num_surfaces: c_int) -> VAStatus {
		ensure!(num_surfaces == 1, "the crate destroys surfaces one at a time");
		// Safe because libva's contract makes `num_surfaces` IDs at `surfaces` readable.
		let id = unsafe { surfaces.read() };
		let mut state = self.call(dpy, Call::DestroySurface(id));
		let live = &mut state.own.live;
		ensure!(
			live.surfaces.remove(&id).is_some(),
			"vaDestroySurfaces on surface {id}, which is not live"
		);
		ensure!(
			live.contexts
				.values()
				.all(|context| context.picture.as_ref().is_none_or(|picture| picture.target != id)),
			"surface {id} destroyed while a picture is decoded into it"
		);
		status(false)
	}

	unsafe fn vaCreateContext(
		&self,
		dpy: VADisplay,
		config_id: VAConfigID,
		picture_width: c_int,
		picture_height: c_int,
		_flag: c_int,
		_render_targets: *mut VASurfaceID,
		_num_render_targets: c_int,
		context: *mut VAContextID,
	) -> VAStatus {
		let mut state = self.check(dpy);
		let profile = state.own.live.configs.get(&config_id).copied();
		ensure!(
			profile.is_some(),
			"vaCreateContext on config {config_id}, which is not live"
		);
		let codec = PROFILES
			.iter()
			.find(|&&(known, _)| Some(known) == profile)
			.map(|&(_, codec)| codec);
		let id = state.id();
		state.calls.push(Call::CreateContext(id));
		state.own.live.contexts.insert(
			id,
			ContextState {
				config: config_id,
				codec,
				size: (picture_width as u32, picture_height as u32),
				picture: None,
			},
		);
		// Safe because libva's contract makes `context` writable.
		unsafe { context.write(id) };
		status(false)
	}

	unsafe fn vaDestroyContext(&self, dpy: VADisplay, context: VAContextID) -> VAStatus {
		let mut state = self.call(dpy, Call::DestroyContext(context));
		let live = &mut state.own.live;
		match live.contexts.remove(&context) {
			Some(removed) => ensure!(
				removed.picture.is_none(),
				"context {context} destroyed with a picture begun"
			),
			None => ensure!(false, "vaDestroyContext on context {context}, which is not live"),
		}
		ensure!(
			live.buffers.values().all(|buffer| buffer.context != context),
			"context {context} destroyed before its buffers"
		);
		status(false)
	}

	unsafe fn vaCreateBuffer(
		&self,
		dpy: VADisplay,
		context: VAContextID,
		type_: VABufferType::Type,
		size: c_uint,
		num_elements: c_uint,
		data: *mut c_void,
		buf_id: *mut VABufferID,
	) -> VAStatus {
		let mut state = self.check(dpy);
		if state.fail_buffers {
			return status(true);
		}
		let codec = state.own.live.contexts.get(&context).map(|context| context.codec);
		ensure!(
			codec.is_some(),
			"vaCreateBuffer on context {context}, which is not live"
		);
		// Safe throughout because libva's contract has `data` point at `num_elements`
		// elements of `size` bytes, which libva copies before returning.
		let contents = match (type_, codec.flatten()) {
			(VABufferType::VAPictureParameterBufferType, Some(Codec::H264)) => {
				unsafe { read_one(data, size, num_elements) }.map_or(Contents::Other, Contents::PictureH264)
			}
			(VABufferType::VAPictureParameterBufferType, Some(Codec::H265)) => {
				unsafe { read_one(data, size, num_elements) }.map_or(Contents::Other, Contents::PictureHevc)
			}
			(VABufferType::VASliceParameterBufferType, Some(Codec::H264)) => {
				Contents::SliceH264(unsafe { read(data, size, num_elements) })
			}
			(VABufferType::VASliceParameterBufferType, Some(Codec::H265)) => {
				unsafe { read_one(data, size, num_elements) }.map_or(Contents::Other, Contents::SliceHevc)
			}
			(VABufferType::VASliceDataBufferType, _) => Contents::SliceData(size as usize * num_elements as usize),
			(VABufferType::VAProcPipelineParameterBufferType, _) => {
				if let Some(params) = unsafe { read_one::<VAProcPipelineParameterBuffer>(data, size, num_elements) } {
					state.pipelines.push(*params);
				}
				Contents::Other
			}
			_ => Contents::Other,
		};
		let id = state.id();
		state.calls.push(Call::CreateBuffer(id));
		state.own.live.buffers.insert(id, BufferState { context, contents });
		// Safe because libva's contract makes `buf_id` writable.
		unsafe { buf_id.write(id) };
		status(false)
	}

	unsafe fn vaMapBuffer(&self, dpy: VADisplay, buf_id: VABufferID, pbuf: *mut *mut c_void) -> VAStatus {
		let mut state = self.call(dpy, Call::MapBuffer(buf_id));
		if state.fail_map {
			return status(true);
		}
		if let Some(image) = state.own.live.images.values_mut().find(|image| image.buffer == buf_id) {
			ensure!(!image.mapped, "image buffer {buf_id} mapped twice");
			image.mapped = true;
			// Safe because libva's contract makes `pbuf` writable.
			unsafe { pbuf.write(image.data.as_mut_ptr().cast()) };
			return status(false);
		}
		ensure!(
			state.own.live.buffers.contains_key(&buf_id),
			"vaMapBuffer on buffer {buf_id}, which is not live"
		);
		let mut mapped: Vec<VACodedBufferSegment> = state
			.coded
			.iter_mut()
			.map(|segment| VACodedBufferSegment {
				size: segment.size,
				status: segment.status,
				buf: segment
					.data
					.as_mut()
					.map_or(std::ptr::null_mut(), |data| data.as_mut_ptr().cast()),
				..Default::default()
			})
			.collect();
		// Link the chain once it is in place, which it stays as the `Vec` moves, through one
		// pointer, so linking a segment does not retag the others.
		let base = mapped.as_mut_ptr();
		for index in 1..mapped.len() {
			// Safe because both indices are in bounds of `mapped`.
			unsafe { (*base.add(index - 1)).next = base.add(index).cast() };
		}
		let head = match mapped.is_empty() {
			true => std::ptr::null_mut(),
			false => base.cast(),
		};
		state.own.mapped = mapped;
		// Safe because libva's contract makes `pbuf` writable.
		unsafe { pbuf.write(head) };
		status(false)
	}

	unsafe fn vaUnmapBuffer(&self, dpy: VADisplay, buf_id: VABufferID) -> VAStatus {
		let mut state = self.call(dpy, Call::UnmapBuffer(buf_id));
		if let Some(image) = state.own.live.images.values_mut().find(|image| image.buffer == buf_id) {
			ensure!(image.mapped, "image buffer {buf_id} unmapped while not mapped");
			image.mapped = false;
			return status(false);
		}
		state.own.mapped.clear();
		status(false)
	}

	unsafe fn vaDestroyBuffer(&self, dpy: VADisplay, buffer_id: VABufferID) -> VAStatus {
		let mut state = self.call(dpy, Call::DestroyBuffer(buffer_id));
		ensure!(
			state.own.live.buffers.remove(&buffer_id).is_some(),
			"vaDestroyBuffer on buffer {buffer_id}, which is not live"
		);
		status(false)
	}

	unsafe fn vaQueryVendorString(&self, dpy: VADisplay) -> *const c_char {
		drop(self.check(dpy));
		c"kodecs-vaapi fake driver".as_ptr()
	}

	unsafe fn vaMaxNumProfiles(&self, dpy: VADisplay) -> c_int {
		drop(self.check(dpy));
		PROFILES.len() as c_int
	}

	unsafe fn vaMaxNumEntrypoints(&self, dpy: VADisplay) -> c_int {
		drop(self.check(dpy));
		1
	}

	unsafe fn vaQueryConfigProfiles(
		&self,
		dpy: VADisplay,
		profile_list: *mut VAProfile::Type,
		num_profiles: *mut c_int,
	) -> VAStatus {
		drop(self.check(dpy));
		for (index, (profile, _)) in PROFILES.iter().enumerate() {
			// Safe because libva's contract makes `vaMaxNumProfiles` entries at `profile_list` writable.
			unsafe { profile_list.add(index).write(*profile) };
		}
		// Safe because libva's contract makes `num_profiles` writable.
		unsafe { num_profiles.write(PROFILES.len() as c_int) };
		status(false)
	}

	unsafe fn vaQueryConfigEntrypoints(
		&self,
		dpy: VADisplay,
		profile: VAProfile::Type,
		entrypoint_list: *mut VAEntrypoint::Type,
		num_entrypoints: *mut c_int,
	) -> VAStatus {
		drop(self.check(dpy));
		let decodes = PROFILES.iter().any(|&(known, _)| known == profile);
		if decodes {
			// Safe because libva's contract makes `vaMaxNumEntrypoints` entries, one, writable.
			unsafe { entrypoint_list.write(VAEntrypoint::VAEntrypointVLD) };
		}
		// Safe because libva's contract makes `num_entrypoints` writable.
		unsafe { num_entrypoints.write(c_int::from(decodes)) };
		status(false)
	}

	unsafe fn vaBeginPicture(&self, dpy: VADisplay, context: VAContextID, render_target: VASurfaceID) -> VAStatus {
		let mut state = self.check(dpy);
		ensure!(
			!state.held.contains(&render_target),
			"a picture is decoded into surface {render_target}, which an exported frame still holds"
		);
		let target = state
			.surface(render_target, "vaBeginPicture")
			.map(|surface| (surface.size, surface.pending));
		let Some(state) = state.own.live.contexts.get_mut(&context) else {
			ensure!(false, "vaBeginPicture on context {context}, which is not live");
			return status(true);
		};
		ensure!(
			state.picture.is_none(),
			"vaBeginPicture on context {context} with a picture already begun"
		);
		if let Some((size, pending)) = target {
			ensure!(
				size == state.size,
				"a {size:?} surface is decoded into on a {:?} context",
				state.size
			);
			ensure!(
				!pending,
				"a picture is decoded into surface {render_target} before the last one into it synced"
			);
		}
		state.picture = Some(InFlight {
			target: render_target,
			rendered: Vec::new(),
		});
		status(false)
	}

	unsafe fn vaRenderPicture(
		&self,
		dpy: VADisplay,
		context: VAContextID,
		buffers: *mut VABufferID,
		num_buffers: c_int,
	) -> VAStatus {
		let ids = match num_buffers {
			0 => &[][..],
			// Safe because libva's contract makes `num_buffers` IDs at `buffers` readable.
			_ => unsafe { std::slice::from_raw_parts(buffers, num_buffers as usize) },
		};
		let mut state = self.check(dpy);
		let live = &mut state.own.live;
		for id in ids {
			ensure!(
				live.buffers.get(id).is_some_and(|buffer| buffer.context == context),
				"vaRenderPicture renders buffer {id}, which is not live on context {context}"
			);
		}
		let picture = live.contexts.get_mut(&context).and_then(|state| state.picture.as_mut());
		let Some(picture) = picture else {
			ensure!(false, "vaRenderPicture on context {context} with no picture begun");
			return status(true);
		};
		for id in ids {
			ensure!(
				!picture.rendered.contains(id),
				"buffer {id} rendered twice into one picture"
			);
			picture.rendered.push(*id);
		}
		status(false)
	}

	unsafe fn vaEndPicture(&self, dpy: VADisplay, context: VAContextID) -> VAStatus {
		self.check(dpy).end(context);
		status(false)
	}

	unsafe fn vaSyncSurface(&self, dpy: VADisplay, render_target: VASurfaceID) -> VAStatus {
		let mut state = self.check(dpy);
		match state.surface(render_target, "vaSyncSurface") {
			Some(surface) => {
				surface.pending = false;
				status(false)
			}
			None => status(true),
		}
	}

	unsafe fn vaExportSurfaceHandle(
		&self,
		dpy: VADisplay,
		surface_id: VASurfaceID,
		mem_type: u32,
		_flags: u32,
		descriptor: *mut c_void,
	) -> VAStatus {
		let mut state = self.check(dpy);
		ensure!(
			mem_type == VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2,
			"an export to memory type {mem_type:#x}"
		);
		let Some((width, height)) = state.readable(surface_id, "vaExportSurfaceHandle") else {
			return status(true);
		};
		let file = std::fs::File::open("/dev/null").expect("open /dev/null to export");
		let pitch = width.next_multiple_of(64);
		let rows = height.next_multiple_of(16);
		let mut exported = VADRMPRIMESurfaceDescriptor {
			fourcc: VA_FOURCC_NV12,
			width,
			height,
			num_objects: 1,
			num_layers: 1,
			..Default::default()
		};
		exported.objects[0].fd = file.into_raw_fd();
		exported.objects[0].size = pitch * rows * 3 / 2;
		exported.layers[0].drm_format = VA_FOURCC_NV12;
		exported.layers[0].num_planes = 2;
		exported.layers[0].offset = [0, pitch * rows, 0, 0];
		exported.layers[0].pitch = [pitch, pitch, 0, 0];
		// Safe because libva's contract has a DRM PRIME 2 export's `descriptor` point at a
		// writable `VADRMPRIMESurfaceDescriptor`, and the caller owns the fd it hands back.
		unsafe { descriptor.cast::<VADRMPRIMESurfaceDescriptor>().write(exported) };
		status(false)
	}

	unsafe fn vaMaxNumImageFormats(&self, dpy: VADisplay) -> c_int {
		drop(self.check(dpy));
		1
	}

	unsafe fn vaQueryImageFormats(
		&self,
		dpy: VADisplay,
		format_list: *mut VAImageFormat,
		num_formats: *mut c_int,
	) -> VAStatus {
		drop(self.check(dpy));
		// Safe because libva's contract makes `vaMaxNumImageFormats` entries, one, at
		// `format_list` writable, and `num_formats` writable.
		unsafe {
			format_list.write(nv12());
			num_formats.write(1);
		}
		status(false)
	}

	unsafe fn vaCreateImage(
		&self,
		dpy: VADisplay,
		format: *mut VAImageFormat,
		width: c_int,
		height: c_int,
		image: *mut VAImage,
	) -> VAStatus {
		let mut state = self.check(dpy);
		// Safe because libva's contract has `format` point at a readable format.
		let fourcc = unsafe { format.read() }.fourcc;
		ensure!(
			fourcc == VA_FOURCC_NV12,
			"an image of fourcc {fourcc:#x}, which the fake never offered"
		);
		let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
			ensure!(false, "a {width}x{height} image");
			return status(true);
		};
		let created = state.image(width, height);
		// Safe because libva's contract makes `image` writable.
		unsafe { image.write(created) };
		status(false)
	}

	unsafe fn vaDestroyImage(&self, dpy: VADisplay, image: VAImageID) -> VAStatus {
		let mut state = self.check(dpy);
		match state.own.live.images.remove(&image) {
			Some(removed) => ensure!(!removed.mapped, "image {image} destroyed while mapped"),
			None => ensure!(false, "vaDestroyImage on image {image}, which is not live"),
		}
		status(false)
	}

	unsafe fn vaGetImage(
		&self,
		dpy: VADisplay,
		surface: VASurfaceID,
		x: c_int,
		y: c_int,
		width: c_uint,
		height: c_uint,
		image: VAImageID,
	) -> VAStatus {
		let mut state = self.check(dpy);
		let size = state.readable(surface, "vaGetImage");
		let Some(target) = state.own.live.images.get(&image) else {
			ensure!(false, "vaGetImage into image {image}, which is not live");
			return status(true);
		};
		ensure!((x, y) == (0, 0), "vaGetImage at ({x}, {y})");
		ensure!(
			width <= target.width && height <= target.height,
			"vaGetImage of {width}x{height} into a {}x{} image",
			target.width,
			target.height
		);
		if let Some((surface_width, surface_height)) = size {
			ensure!(
				width <= surface_width && height <= surface_height,
				"vaGetImage of {width}x{height} from a {surface_width}x{surface_height} surface"
			);
		}
		status(false)
	}

	unsafe fn vaPutImage(
		&self,
		dpy: VADisplay,
		surface: VASurfaceID,
		image: VAImageID,
		_src_x: c_int,
		_src_y: c_int,
		_src_width: c_uint,
		_src_height: c_uint,
		_dest_x: c_int,
		_dest_y: c_int,
		_dest_width: c_uint,
		_dest_height: c_uint,
	) -> VAStatus {
		let mut state = self.check(dpy);
		ensure!(
			state.own.live.images.contains_key(&image),
			"vaPutImage from image {image}, which is not live"
		);
		if let Some(surface) = state.surface(surface, "vaPutImage") {
			surface.written = true;
			surface.pending = true;
		}
		status(false)
	}

	unsafe fn vaDeriveImage(&self, dpy: VADisplay, surface: VASurfaceID, image: *mut VAImage) -> VAStatus {
		let mut state = self.check(dpy);
		if state.fail_derive {
			return status(true);
		}
		let Some((width, height)) = state.readable(surface, "vaDeriveImage") else {
			return status(true);
		};
		let derived = state.image(width, height);
		// Safe because libva's contract makes `image` writable.
		unsafe { image.write(derived) };
		status(false)
	}

	// The calls below are not faked yet; a test reaching one fails loudly.

	unsafe fn vaGetConfigAttributes(
		&self,
		_dpy: VADisplay,
		_profile: VAProfile::Type,
		_entrypoint: VAEntrypoint::Type,
		_attrib_list: *mut VAConfigAttrib,
		_num_attribs: c_int,
	) -> VAStatus {
		unimplemented!("vaGetConfigAttributes")
	}

	unsafe fn vaQuerySurfaceAttributes(
		&self,
		_dpy: VADisplay,
		_config: VAConfigID,
		_attrib_list: *mut VASurfaceAttrib,
		_num_attribs: *mut c_uint,
	) -> VAStatus {
		unimplemented!("vaQuerySurfaceAttributes")
	}
}

// Safe because the raw pointers `State` holds point only into the state itself, which the mutex
// guards, and the fake hands them to one display's calls at a time.
unsafe impl Send for Mock {}
unsafe impl Sync for Mock {}
