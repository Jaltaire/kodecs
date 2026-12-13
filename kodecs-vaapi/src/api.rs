//! The libva calls the crate makes, behind a trait so tests can stand in for a driver.

use std::os::raw::{c_char, c_int, c_uint, c_void};

use crate::bindings::{
	VABufferID, VABufferType, VAConfigAttrib, VAConfigID, VAContextID, VADisplay, VAEntrypoint, VAImage, VAImageFormat,
	VAImageID, VAProfile, VAStatus, VASurfaceAttrib, VASurfaceID, Va,
};

macro_rules! va_api {
	($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)+) => {
		/// The libva entry points the crate calls, each with libva's signature and contract.
		///
		/// A [`Display`](crate::Display) holds the implementation every object made from it calls
		/// through: the dlopen'd `&'static Va` in production, and a fake driver in tests.
		#[expect(non_snake_case, reason = "each method is named for the libva function it stands for")]
		#[expect(clippy::too_many_arguments, reason = "each method takes the arguments of its libva function")]
		pub(crate) trait VaApi: Send + Sync + std::panic::RefUnwindSafe {
			$(
				/// # Safety
				///
				/// The caller upholds libva's contract for the function of this name.
				unsafe fn $name(&self, $($arg: $ty),*) -> $ret;
			)+
		}

		impl VaApi for &'static Va {
			$(
				unsafe fn $name(&self, $($arg: $ty),*) -> $ret {
					// Safe because the caller upholds libva's contract for this call.
					unsafe { Va::$name(*self, $($arg),*) }
				}
			)+
		}
	};
}

va_api! {
	fn vaGetDisplayDRM(fd: c_int) -> VADisplay;
	fn vaInitialize(dpy: VADisplay, major_version: *mut c_int, minor_version: *mut c_int) -> VAStatus;
	fn vaTerminate(dpy: VADisplay) -> VAStatus;
	fn vaQueryVendorString(dpy: VADisplay) -> *const c_char;
	fn vaMaxNumProfiles(dpy: VADisplay) -> c_int;
	fn vaMaxNumEntrypoints(dpy: VADisplay) -> c_int;
	fn vaQueryConfigProfiles(dpy: VADisplay, profile_list: *mut VAProfile::Type, num_profiles: *mut c_int) -> VAStatus;
	fn vaQueryConfigEntrypoints(
		dpy: VADisplay,
		profile: VAProfile::Type,
		entrypoint_list: *mut VAEntrypoint::Type,
		num_entrypoints: *mut c_int,
	) -> VAStatus;
	fn vaGetConfigAttributes(
		dpy: VADisplay,
		profile: VAProfile::Type,
		entrypoint: VAEntrypoint::Type,
		attrib_list: *mut VAConfigAttrib,
		num_attribs: c_int,
	) -> VAStatus;
	fn vaCreateConfig(
		dpy: VADisplay,
		profile: VAProfile::Type,
		entrypoint: VAEntrypoint::Type,
		attrib_list: *mut VAConfigAttrib,
		num_attribs: c_int,
		config_id: *mut VAConfigID,
	) -> VAStatus;
	fn vaDestroyConfig(dpy: VADisplay, config_id: VAConfigID) -> VAStatus;
	fn vaQuerySurfaceAttributes(
		dpy: VADisplay,
		config: VAConfigID,
		attrib_list: *mut VASurfaceAttrib,
		num_attribs: *mut c_uint,
	) -> VAStatus;
	fn vaCreateSurfaces(
		dpy: VADisplay,
		format: c_uint,
		width: c_uint,
		height: c_uint,
		surfaces: *mut VASurfaceID,
		num_surfaces: c_uint,
		attrib_list: *mut VASurfaceAttrib,
		num_attribs: c_uint,
	) -> VAStatus;
	fn vaDestroySurfaces(dpy: VADisplay, surfaces: *mut VASurfaceID, num_surfaces: c_int) -> VAStatus;
	fn vaCreateContext(
		dpy: VADisplay,
		config_id: VAConfigID,
		picture_width: c_int,
		picture_height: c_int,
		flag: c_int,
		render_targets: *mut VASurfaceID,
		num_render_targets: c_int,
		context: *mut VAContextID,
	) -> VAStatus;
	fn vaDestroyContext(dpy: VADisplay, context: VAContextID) -> VAStatus;
	fn vaCreateBuffer(
		dpy: VADisplay,
		context: VAContextID,
		type_: VABufferType::Type,
		size: c_uint,
		num_elements: c_uint,
		data: *mut c_void,
		buf_id: *mut VABufferID,
	) -> VAStatus;
	fn vaMapBuffer(dpy: VADisplay, buf_id: VABufferID, pbuf: *mut *mut c_void) -> VAStatus;
	fn vaUnmapBuffer(dpy: VADisplay, buf_id: VABufferID) -> VAStatus;
	fn vaDestroyBuffer(dpy: VADisplay, buffer_id: VABufferID) -> VAStatus;
	fn vaExportSurfaceHandle(
		dpy: VADisplay,
		surface_id: VASurfaceID,
		mem_type: u32,
		flags: u32,
		descriptor: *mut c_void,
	) -> VAStatus;
	fn vaBeginPicture(dpy: VADisplay, context: VAContextID, render_target: VASurfaceID) -> VAStatus;
	fn vaRenderPicture(dpy: VADisplay, context: VAContextID, buffers: *mut VABufferID, num_buffers: c_int) -> VAStatus;
	fn vaEndPicture(dpy: VADisplay, context: VAContextID) -> VAStatus;
	fn vaSyncSurface(dpy: VADisplay, render_target: VASurfaceID) -> VAStatus;
	fn vaMaxNumImageFormats(dpy: VADisplay) -> c_int;
	fn vaQueryImageFormats(dpy: VADisplay, format_list: *mut VAImageFormat, num_formats: *mut c_int) -> VAStatus;
	fn vaCreateImage(
		dpy: VADisplay,
		format: *mut VAImageFormat,
		width: c_int,
		height: c_int,
		image: *mut VAImage,
	) -> VAStatus;
	fn vaDestroyImage(dpy: VADisplay, image: VAImageID) -> VAStatus;
	fn vaGetImage(
		dpy: VADisplay,
		surface: VASurfaceID,
		x: c_int,
		y: c_int,
		width: c_uint,
		height: c_uint,
		image: VAImageID,
	) -> VAStatus;
	fn vaPutImage(
		dpy: VADisplay,
		surface: VASurfaceID,
		image: VAImageID,
		src_x: c_int,
		src_y: c_int,
		src_width: c_uint,
		src_height: c_uint,
		dest_x: c_int,
		dest_y: c_int,
		dest_width: c_uint,
		dest_height: c_uint,
	) -> VAStatus;
	fn vaDeriveImage(dpy: VADisplay, surface: VASurfaceID, image: *mut VAImage) -> VAStatus;
}
