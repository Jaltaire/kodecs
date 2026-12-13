//! A fake libva driver, so what the crate does around libva is tested without a GPU.

use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::api::VaApi;
use crate::bindings::{
	VABufferID, VABufferType, VACodedBufferSegment, VAConfigAttrib, VAConfigID, VAContextID,
	VADRMPRIMESurfaceDescriptor, VADisplay, VAEntrypoint, VAImage, VAImageFormat, VAImageID,
	VAProcPipelineParameterBuffer, VAProfile, VAStatus, VASurfaceAttrib, VASurfaceAttribType, VASurfaceID,
	VA_STATUS_ERROR_OPERATION_FAILED, VA_STATUS_SUCCESS,
};
use crate::{Config, Context, Display};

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
}

impl State {
	fn id(&mut self) -> u32 {
		self.own.next_id += 1;
		self.own.next_id
	}
}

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

	pub(crate) fn state(&self) -> MutexGuard<'_, State> {
		self.0.lock().expect("poisoned")
	}

	/// Returns the calls seen so far, forgetting them.
	pub(crate) fn take_calls(&self) -> Vec<Call> {
		std::mem::take(&mut self.state().calls)
	}

	/// Records `call`, after checking `dpy` is the display this fake opened, and returns the state.
	fn call(&self, dpy: VADisplay, call: Call) -> MutexGuard<'_, State> {
		assert_eq!(dpy, self.handle(), "a call on a display the fake did not open");
		let mut state = self.state();
		state.calls.push(call);
		state
	}

	/// Records `call` as [`call`](Self::call) does, and succeeds.
	fn record(&self, dpy: VADisplay, call: Call) -> VAStatus {
		drop(self.call(dpy, call));
		status(false)
	}

	fn handle(&self) -> VADisplay {
		std::ptr::from_ref(self).cast_mut().cast()
	}
}

/// Opens a fake display with a config and context on it, forgetting the calls that took.
pub(crate) fn context(state: State) -> (Rc<Context>, Config, Arc<Mock>) {
	let (display, mock) = Mock::open(state);
	let config = display
		.create_config(vec![], VAProfile::VAProfileH264Main, VAEntrypoint::VAEntrypointEncSlice)
		.expect("create a config");
	let context = display
		.create_context::<()>(&config, 64, 64, None, true)
		.expect("create a context");
	mock.take_calls();
	(context, config, mock)
}

fn status(failed: bool) -> VAStatus {
	match failed {
		true => VA_STATUS_ERROR_OPERATION_FAILED as VAStatus,
		false => VA_STATUS_SUCCESS as VAStatus,
	}
}

impl VaApi for Mock {
	unsafe fn vaGetDisplayDRM(&self, _fd: c_int) -> VADisplay {
		self.handle()
	}

	unsafe fn vaInitialize(&self, dpy: VADisplay, _major: *mut c_int, _minor: *mut c_int) -> VAStatus {
		self.call(dpy, Call::Initialize).initialize
	}

	unsafe fn vaTerminate(&self, dpy: VADisplay) -> VAStatus {
		self.record(dpy, Call::Terminate)
	}

	unsafe fn vaCreateConfig(
		&self,
		dpy: VADisplay,
		_profile: VAProfile::Type,
		_entrypoint: VAEntrypoint::Type,
		_attrib_list: *mut VAConfigAttrib,
		_num_attribs: c_int,
		config_id: *mut VAConfigID,
	) -> VAStatus {
		let mut state = self.state();
		let id = state.id();
		drop(state);
		self.record(dpy, Call::CreateConfig(id));
		// Safe because libva's contract makes `config_id` writable.
		unsafe { config_id.write(id) };
		status(false)
	}

	unsafe fn vaDestroyConfig(&self, dpy: VADisplay, config_id: VAConfigID) -> VAStatus {
		self.record(dpy, Call::DestroyConfig(config_id))
	}

	unsafe fn vaCreateSurfaces(
		&self,
		dpy: VADisplay,
		_format: c_uint,
		_width: c_uint,
		_height: c_uint,
		surfaces: *mut VASurfaceID,
		num_surfaces: c_uint,
		attrib_list: *mut VASurfaceAttrib,
		num_attribs: c_uint,
	) -> VAStatus {
		assert_eq!(num_surfaces, 1, "the crate makes surfaces one at a time");
		let attribs = match num_attribs {
			0 => &[][..],
			// Safe because libva's contract makes `num_attribs` attributes at `attrib_list` readable.
			_ => unsafe { std::slice::from_raw_parts(attrib_list, num_attribs as usize) },
		};
		let mut state = self.state();
		for attrib in attribs {
			if attrib.type_ == VASurfaceAttribType::VASurfaceAttribExternalBufferDescriptor {
				// Safe because the crate imports only DRM PRIME descriptors, and libva's contract
				// has this attribute point at one, which the driver reads during the call.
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
		drop(state);
		self.record(dpy, Call::CreateSurface(id));
		// Safe because libva's contract makes `num_surfaces` IDs at `surfaces` writable.
		unsafe { surfaces.write(id) };
		status(false)
	}

	unsafe fn vaDestroySurfaces(&self, dpy: VADisplay, surfaces: *mut VASurfaceID, num_surfaces: c_int) -> VAStatus {
		assert_eq!(num_surfaces, 1, "the crate destroys surfaces one at a time");
		// Safe because libva's contract makes `num_surfaces` IDs at `surfaces` readable.
		let id = unsafe { surfaces.read() };
		self.record(dpy, Call::DestroySurface(id))
	}

	unsafe fn vaCreateContext(
		&self,
		dpy: VADisplay,
		_config_id: VAConfigID,
		_picture_width: c_int,
		_picture_height: c_int,
		_flag: c_int,
		_render_targets: *mut VASurfaceID,
		_num_render_targets: c_int,
		context: *mut VAContextID,
	) -> VAStatus {
		let mut state = self.state();
		let id = state.id();
		drop(state);
		self.record(dpy, Call::CreateContext(id));
		// Safe because libva's contract makes `context` writable.
		unsafe { context.write(id) };
		status(false)
	}

	unsafe fn vaDestroyContext(&self, dpy: VADisplay, context: VAContextID) -> VAStatus {
		self.record(dpy, Call::DestroyContext(context))
	}

	unsafe fn vaCreateBuffer(
		&self,
		dpy: VADisplay,
		_context: VAContextID,
		type_: VABufferType::Type,
		size: c_uint,
		num_elements: c_uint,
		data: *mut c_void,
		buf_id: *mut VABufferID,
	) -> VAStatus {
		let mut state = self.state();
		if state.fail_buffers {
			return status(true);
		}
		if type_ == VABufferType::VAProcPipelineParameterBufferType {
			assert_eq!(
				(size as usize, num_elements),
				(size_of::<VAProcPipelineParameterBuffer>(), 1)
			);
			// Safe because libva's contract has `data` point at the parameters, which libva copies.
			let params = unsafe { data.cast::<VAProcPipelineParameterBuffer>().read() };
			state.pipelines.push(params);
		}
		let id = state.id();
		drop(state);
		self.record(dpy, Call::CreateBuffer(id));
		// Safe because libva's contract makes `buf_id` writable.
		unsafe { buf_id.write(id) };
		status(false)
	}

	unsafe fn vaMapBuffer(&self, dpy: VADisplay, buf_id: VABufferID, pbuf: *mut *mut c_void) -> VAStatus {
		let mut state = self.call(dpy, Call::MapBuffer(buf_id));
		if state.fail_map {
			return status(true);
		}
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
		self.call(dpy, Call::UnmapBuffer(buf_id)).own.mapped.clear();
		status(false)
	}

	unsafe fn vaDestroyBuffer(&self, dpy: VADisplay, buffer_id: VABufferID) -> VAStatus {
		self.record(dpy, Call::DestroyBuffer(buffer_id))
	}

	// The calls below are not faked yet; a test reaching one fails loudly.

	unsafe fn vaQueryVendorString(&self, _dpy: VADisplay) -> *const c_char {
		unimplemented!("vaQueryVendorString")
	}

	unsafe fn vaMaxNumProfiles(&self, _dpy: VADisplay) -> c_int {
		unimplemented!("vaMaxNumProfiles")
	}

	unsafe fn vaMaxNumEntrypoints(&self, _dpy: VADisplay) -> c_int {
		unimplemented!("vaMaxNumEntrypoints")
	}

	unsafe fn vaQueryConfigProfiles(
		&self,
		_dpy: VADisplay,
		_profile_list: *mut VAProfile::Type,
		_num_profiles: *mut c_int,
	) -> VAStatus {
		unimplemented!("vaQueryConfigProfiles")
	}

	unsafe fn vaQueryConfigEntrypoints(
		&self,
		_dpy: VADisplay,
		_profile: VAProfile::Type,
		_entrypoint_list: *mut VAEntrypoint::Type,
		_num_entrypoints: *mut c_int,
	) -> VAStatus {
		unimplemented!("vaQueryConfigEntrypoints")
	}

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

	unsafe fn vaExportSurfaceHandle(
		&self,
		_dpy: VADisplay,
		_surface_id: VASurfaceID,
		_mem_type: u32,
		_flags: u32,
		_descriptor: *mut c_void,
	) -> VAStatus {
		unimplemented!("vaExportSurfaceHandle")
	}

	unsafe fn vaBeginPicture(&self, _dpy: VADisplay, _context: VAContextID, _render_target: VASurfaceID) -> VAStatus {
		unimplemented!("vaBeginPicture")
	}

	unsafe fn vaRenderPicture(
		&self,
		_dpy: VADisplay,
		_context: VAContextID,
		_buffers: *mut VABufferID,
		_num_buffers: c_int,
	) -> VAStatus {
		unimplemented!("vaRenderPicture")
	}

	unsafe fn vaEndPicture(&self, _dpy: VADisplay, _context: VAContextID) -> VAStatus {
		unimplemented!("vaEndPicture")
	}

	unsafe fn vaSyncSurface(&self, _dpy: VADisplay, _render_target: VASurfaceID) -> VAStatus {
		unimplemented!("vaSyncSurface")
	}

	unsafe fn vaMaxNumImageFormats(&self, _dpy: VADisplay) -> c_int {
		unimplemented!("vaMaxNumImageFormats")
	}

	unsafe fn vaQueryImageFormats(
		&self,
		_dpy: VADisplay,
		_format_list: *mut VAImageFormat,
		_num_formats: *mut c_int,
	) -> VAStatus {
		unimplemented!("vaQueryImageFormats")
	}

	unsafe fn vaCreateImage(
		&self,
		_dpy: VADisplay,
		_format: *mut VAImageFormat,
		_width: c_int,
		_height: c_int,
		_image: *mut VAImage,
	) -> VAStatus {
		unimplemented!("vaCreateImage")
	}

	unsafe fn vaDestroyImage(&self, _dpy: VADisplay, _image: VAImageID) -> VAStatus {
		unimplemented!("vaDestroyImage")
	}

	unsafe fn vaGetImage(
		&self,
		_dpy: VADisplay,
		_surface: VASurfaceID,
		_x: c_int,
		_y: c_int,
		_width: c_uint,
		_height: c_uint,
		_image: VAImageID,
	) -> VAStatus {
		unimplemented!("vaGetImage")
	}

	unsafe fn vaPutImage(
		&self,
		_dpy: VADisplay,
		_surface: VASurfaceID,
		_image: VAImageID,
		_src_x: c_int,
		_src_y: c_int,
		_src_width: c_uint,
		_src_height: c_uint,
		_dest_x: c_int,
		_dest_y: c_int,
		_dest_width: c_uint,
		_dest_height: c_uint,
	) -> VAStatus {
		unimplemented!("vaPutImage")
	}

	unsafe fn vaDeriveImage(&self, _dpy: VADisplay, _surface: VASurfaceID, _image: *mut VAImage) -> VAStatus {
		unimplemented!("vaDeriveImage")
	}
}

// Safe because the raw pointers `State` holds point only into the state itself, which the mutex
// guards, and the fake hands them to one display's calls at a time.
unsafe impl Send for Mock {}
unsafe impl Sync for Mock {}
