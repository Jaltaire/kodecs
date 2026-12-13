//! Defines traits and types for dealing with input and output buffers.

use std::{cell::Cell, ffi::c_void, mem::ManuallyDrop, ptr, rc::Rc};

use super::{
	encoder::Encoder,
	result::{EncodeError, ErrorKind, StatusExt},
	session::Session,
};
use crate::sys::nvEncodeAPI::{
	NV_ENC_BUFFER_FORMAT, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_BITSTREAM_BUFFER_VER,
	NV_ENC_CREATE_INPUT_BUFFER, NV_ENC_CREATE_INPUT_BUFFER_VER, NV_ENC_INPUT_RESOURCE_TYPE, NV_ENC_LOCK_BITSTREAM,
	NV_ENC_LOCK_BITSTREAM_VER, NV_ENC_LOCK_INPUT_BUFFER, NV_ENC_LOCK_INPUT_BUFFER_VER, NV_ENC_MAP_INPUT_RESOURCE,
	NV_ENC_MAP_INPUT_RESOURCE_VER, NV_ENC_PIC_TYPE, NV_ENC_REGISTER_RESOURCE, NV_ENC_REGISTER_RESOURCE_VER,
};

pub(crate) mod sealed {
	pub trait Input {
		/// Give up an input the driver may still be reading: leak its handle, but
		/// release its encoder reference so the session can still be destroyed.
		fn abandon(self);

		/// Detach an input the driver accepted but has not finished with.
		fn hold(self) -> HeldInput;
	}

	/// The input of a held picture.
	#[derive(Debug)]
	pub enum HeldInput {
		Buffer(super::Buffer),
		Mapping(super::HeldMapping),
	}

	/// A picture the driver accepted without producing output, kept until it
	/// proves it is done with its buffers. Dropping releases them: destroying
	/// buffers and unmapping a mapped input.
	#[derive(Debug)]
	pub struct HeldPicture {
		pub(crate) input: HeldInput,
		pub(crate) output: super::Bitstream,
	}

	impl HeldPicture {
		/// Give up both buffers: the driver may still be using them.
		pub(crate) fn abandon(self) {
			match self.input {
				HeldInput::Buffer(buffer) => buffer.abandon(),
				HeldInput::Mapping(mapping) => mapping.abandon(),
			}
			self.output.abandon();
		}
	}
}

/// An input buffer created or registered by this crate.
///
/// This trait is sealed so safe callers cannot forge driver handles.
///
/// ```compile_fail
/// use std::rc::Rc;
/// use kodecs_nvenc::{Encoder, EncoderInput};
/// struct Forged;
/// impl EncoderInput for Forged {
///     fn pitch(&self) -> u32 { 0 }
///     fn handle(&mut self) -> *mut std::ffi::c_void { std::ptr::null_mut() }
///     fn encoder(&self) -> &Rc<Encoder> { unimplemented!() }
/// }
/// ```
pub trait EncoderInput: sealed::Input {
	/// Get the pitch (AKA stride) of the input resource.
	fn pitch(&self) -> u32;

	/// Get the handle of the input resource.
	fn handle(&mut self) -> *mut c_void;

	/// Get the encoder that owns this input.
	fn encoder(&self) -> &Rc<Encoder>;
}

/// The driver calls behind an external resource, injectable so rollback can be
/// tested without an NVIDIA driver.
trait ResourceApi {
	fn register_resource(&self, params: &mut NV_ENC_REGISTER_RESOURCE) -> Result<*mut c_void, EncodeError>;
	fn map_input_resource(&self, registered: *mut c_void) -> Result<*mut c_void, EncodeError>;
	fn unmap_input_resource(&self, mapped: *mut c_void) -> Result<(), EncodeError>;
	fn unregister_resource(&self, registered: *mut c_void) -> Result<(), EncodeError>;
}

impl ResourceApi for Rc<Encoder> {
	fn register_resource(&self, params: &mut NV_ENC_REGISTER_RESOURCE) -> Result<*mut c_void, EncodeError> {
		unsafe { (self.api.register_resource)(self.ptr, params) }.result(self)?;
		Ok(params.registeredResource)
	}

	fn map_input_resource(&self, registered: *mut c_void) -> Result<*mut c_void, EncodeError> {
		let mut params = NV_ENC_MAP_INPUT_RESOURCE {
			version: NV_ENC_MAP_INPUT_RESOURCE_VER,
			registeredResource: registered,
			mappedResource: ptr::null_mut(),
			mappedBufferFmt: NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_UNDEFINED,
			..Default::default()
		};
		unsafe { (self.api.map_input_resource)(self.ptr, &mut params) }.result(self)?;
		Ok(params.mappedResource)
	}

	fn unmap_input_resource(&self, mapped: *mut c_void) -> Result<(), EncodeError> {
		unsafe { (self.api.unmap_input_resource)(self.ptr, mapped) }.result(self)
	}

	fn unregister_resource(&self, registered: *mut c_void) -> Result<(), EncodeError> {
		unsafe { (self.api.unregister_resource)(self.ptr, registered) }.result(self)
	}
}

/// Functions for creating input and output buffers.
impl Session {
	/// Create a [`Buffer`].
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#creating-resources-required-to-hold-input-output-data).
	///
	/// # Errors
	///
	/// Could error if the `width`, `height`, or `buffer_format` is invalid,
	/// or if we run out of memory. Returns [`ErrorKind::UnsupportedParam`] for
	/// a `buffer_format` whose plane layout this crate does not know.
	///
	/// See [`Session::encode_picture`] for a complete encoding example.
	pub fn create_input_buffer(&self) -> Result<Buffer, EncodeError> {
		// Refuse up front: without the layout, no lock could be bounded.
		if frame_len(self.inner.buffer_format, 0, 0).is_none() {
			return Err(EncodeError::new(
				ErrorKind::UnsupportedParam,
				Some(format!("no input buffer layout for {:?}", self.inner.buffer_format)),
			));
		}
		let mut create_input_buffer_params = NV_ENC_CREATE_INPUT_BUFFER {
			version: NV_ENC_CREATE_INPUT_BUFFER_VER,
			width: self.inner.width,
			height: self.inner.height,
			bufferFmt: self.inner.buffer_format,
			inputBuffer: ptr::null_mut(),
			..Default::default()
		};
		unsafe {
			(self.inner.encoder.api.create_input_buffer)(self.inner.encoder.ptr, &mut create_input_buffer_params)
		}
		.result(&self.inner.encoder)?;
		let mut buffer = Buffer {
			ptr: create_input_buffer_params.inputBuffer,
			// Learned by the probe lock below.
			pitch: 0,
			format: self.inner.buffer_format,
			height: self.inner.height,
			encoder: self.inner.encoder.clone(),
		};
		// NVENC picks the pitch, and reports it only from a lock, so take one now:
		// a submission must never describe the buffer with a guessed pitch.
		drop(buffer.lock()?);
		Ok(buffer)
	}

	/// Create a [`Bitstream`].
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#creating-resources-required-to-hold-input-output-data).
	///
	/// # Errors
	///
	/// Returns a driver error if the output buffer cannot be allocated.
	///
	/// See [`Session::encode_picture`] for a complete encoding example.
	pub fn create_output_bitstream(&self) -> Result<Bitstream, EncodeError> {
		let mut create_bitstream_buffer_params = NV_ENC_CREATE_BITSTREAM_BUFFER {
			version: NV_ENC_CREATE_BITSTREAM_BUFFER_VER,
			bitstreamBuffer: ptr::null_mut(),
			..Default::default()
		};
		unsafe {
			(self.inner.encoder.api.create_bitstream_buffer)(
				self.inner.encoder.ptr,
				&mut create_bitstream_buffer_params,
			)
		}
		.result(&self.inner.encoder)?;
		Ok(Bitstream {
			ptr: create_bitstream_buffer_params.bitstreamBuffer,
			encoder: self.inner.encoder.clone(),
		})
	}

	/// Create a [`RegisteredResource`].
	///
	/// This function is generic in the marker. This is so that you can
	/// optionally put a value on the [`RegisteredResource`] to make sure that
	/// value does not get dropped while the resource is registered.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#input-buffers-allocated-externally).
	///
	/// `allocation_height` is the number of luma rows the allocation holds,
	/// which can exceed the session's encoded height (a CUDA decoder may
	/// allocate 1088 rows for a 1080-row picture). NVENC locates every later
	/// plane from it, such as the NV12 chroma plane at `allocation_height`
	/// rows of `pitch` bytes, and encodes only the session's rows.
	///
	/// # Errors
	///
	/// Returns [`ErrorKind::InvalidParam`] when `allocation_height` is below the
	/// session's encoded height, or a driver error if registration fails, the
	/// resource is invalid, or we run out of memory. A failed registration
	/// releases `marker`. Mapping errors surface from [`RegisteredResource::map`].
	///
	/// # Safety
	///
	/// `resource_to_register` must identify a live allocation of the requested
	/// type, the session's width, and `allocation_height` luma rows. `marker`
	/// must own everything needed to keep that allocation valid until it is
	/// unregistered, which a session still holding its mapping can delay past
	/// the returned resource's drop. For a CUDA device pointer, supply the
	/// stride in bytes (a multiple of four), with storage for every plane at
	/// `allocation_height`. Synchronize writes before mapping and do not write
	/// to the allocation until it is unmapped.
	pub unsafe fn register_generic_resource<T>(
		&self,
		marker: T,
		resource_type: NV_ENC_INPUT_RESOURCE_TYPE,
		resource_to_register: *mut c_void,
		pitch: u32,
		allocation_height: u32,
	) -> Result<RegisteredResource<T>, EncodeError> {
		if allocation_height < self.inner.height {
			return Err(EncodeError::new(
				ErrorKind::InvalidParam,
				Some("allocation shorter than the encoded picture".into()),
			));
		}
		let mut params = NV_ENC_REGISTER_RESOURCE {
			version: NV_ENC_REGISTER_RESOURCE_VER,
			resourceType: resource_type,
			width: self.inner.width,
			height: allocation_height,
			pitch,
			resourceToRegister: resource_to_register,
			bufferFormat: self.inner.buffer_format,
			..Default::default()
		};
		let registration = Rc::new(Registration::new(self.inner.encoder.clone(), marker, &mut params)?);
		Ok(RegisteredResource { registration, pitch })
	}
}

/// Abstraction around input buffer allocated using
/// the NVIDIA Video Encoder API.
///
/// The buffer is automatically destroyed when dropped. It shares its session's
/// driver handle, which is not thread-safe, so it cannot leave its thread:
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::Buffer>();
/// ```
#[derive(Debug)]
pub struct Buffer {
	pub(crate) ptr: *mut c_void,
	/// The pitch NVENC reported at the latest lock.
	pitch: u32,
	format: NV_ENC_BUFFER_FORMAT,
	/// Luma rows, the session's encoded height.
	height: u32,
	encoder: Rc<Encoder>,
}

impl Buffer {
	/// Lock the input buffer.
	///
	/// On a successful lock you get a [`BufferLock`] which can be used to write
	/// data to the input buffer. On drop, [`BufferLock`] will unlock the
	/// buffer. Use [`BufferLock::pitch`] when copying rows into it.
	///
	/// This function will block until a lock is acquired.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#input-buffers-allocated-through-nvidia-video-encoder-interface).
	///
	/// # Errors
	///
	/// Could error if we run out of memory.
	///
	/// See [`Session::encode_picture`] for a complete encoding example.
	pub fn lock(&mut self) -> Result<BufferLock<'_>, EncodeError> {
		let mut lock_input_buffer_params = NV_ENC_LOCK_INPUT_BUFFER {
			version: NV_ENC_LOCK_INPUT_BUFFER_VER,
			inputBuffer: self.ptr,
			..Default::default()
		};
		unsafe { (self.encoder.api.lock_input_buffer)(self.encoder.ptr, &mut lock_input_buffer_params) }
			.result(&self.encoder)?;

		let data_ptr = lock_input_buffer_params.bufferDataPtr;
		let pitch = lock_input_buffer_params.pitch;
		let len = frame_len(self.format, pitch, self.height);
		let (false, Some(len)) = (data_ptr.is_null(), len) else {
			// The caller never receives a lock to drop, so unlock here.
			let _ = unsafe { (self.encoder.api.unlock_input_buffer)(self.encoder.ptr, self.ptr) }.result(&self.encoder);
			let reason = match data_ptr.is_null() {
				true => "the driver locked an input buffer at a null address",
				false => "the locked input buffer's size is unknown or overflows",
			};
			return Err(EncodeError::new(ErrorKind::InvalidPtr, Some(reason.into())));
		};
		self.pitch = pitch;

		Ok(BufferLock {
			buffer: self,
			data_ptr: data_ptr.cast(),
			len,
			pitch,
		})
	}
}

/// The bytes a pitched picture of `format` occupies, laid out as NVENC reads
/// it: planar 4:2:0 chroma rows are half the luma pitch, rounded up.
fn frame_len(format: NV_ENC_BUFFER_FORMAT, pitch: u32, height: u32) -> Option<usize> {
	type F = NV_ENC_BUFFER_FORMAT;
	let pitch = usize::try_from(pitch).ok()?;
	let height = usize::try_from(height).ok()?;
	let luma = pitch.checked_mul(height)?;
	let chroma_height = height.div_ceil(2);
	match format {
		F::NV_ENC_BUFFER_FORMAT_NV12 | F::NV_ENC_BUFFER_FORMAT_YUV420_10BIT => {
			luma.checked_add(pitch.checked_mul(chroma_height)?)
		}
		F::NV_ENC_BUFFER_FORMAT_YV12 | F::NV_ENC_BUFFER_FORMAT_IYUV => {
			let chroma = pitch.div_ceil(2).checked_mul(chroma_height)?;
			luma.checked_add(chroma.checked_mul(2)?)
		}
		F::NV_ENC_BUFFER_FORMAT_YUV444 | F::NV_ENC_BUFFER_FORMAT_YUV444_10BIT => luma.checked_mul(3),
		F::NV_ENC_BUFFER_FORMAT_ARGB
		| F::NV_ENC_BUFFER_FORMAT_ARGB10
		| F::NV_ENC_BUFFER_FORMAT_AYUV
		| F::NV_ENC_BUFFER_FORMAT_ABGR
		| F::NV_ENC_BUFFER_FORMAT_ABGR10
		| F::NV_ENC_BUFFER_FORMAT_U8 => Some(luma),
		// Undefined, or a format newer than these headers.
		_ => None,
	}
}

impl Drop for Buffer {
	fn drop(&mut self) {
		let _ = unsafe { (self.encoder.api.destroy_input_buffer)(self.encoder.ptr, self.ptr) }.result(&self.encoder);
	}
}

impl sealed::Input for Buffer {
	fn abandon(self) {
		// Skip `Drop`: destroying the buffer could free memory the driver still reads.
		let this = ManuallyDrop::new(self);
		// SAFETY: read once from a value whose destructor never runs.
		drop(unsafe { ptr::read(&this.encoder) });
	}

	fn hold(self) -> sealed::HeldInput {
		sealed::HeldInput::Buffer(self)
	}
}

impl EncoderInput for Buffer {
	fn pitch(&self) -> u32 {
		self.pitch
	}

	fn handle(&mut self) -> *mut c_void {
		self.ptr
	}

	fn encoder(&self) -> &Rc<Encoder> {
		&self.encoder
	}
}

/// An RAII lock on the input buffer.
///
/// This type is created via [`Buffer::lock`].
/// The purpose of this type is similar to [`std::sync::MutexGuard`] -
/// it automatically unlocks the buffer when the lock goes out of scope.
#[derive(Debug)]
pub struct BufferLock<'a> {
	buffer: &'a Buffer,
	data_ptr: *mut u8,
	/// The bytes the locked picture occupies from `data_ptr`.
	len: usize,
	pitch: u32,
}

impl BufferLock<'_> {
	/// The row stride (pitch), in bytes, NVENC chose for this input buffer. It
	/// may exceed the visible width, so a tightly-packed frame must be written
	/// row by row at this stride. See [`write_rows`](Self::write_rows).
	#[must_use]
	pub fn pitch(&self) -> u32 {
		self.pitch
	}

	/// Copy `rows` rows of `row_bytes` bytes each from tightly-packed `src` into
	/// the buffer, starting at byte offset `dst_offset` and placing successive
	/// rows `dst_stride` bytes apart. This is the pitched write needed for planar
	/// input (e.g. IYUV) whose plane row stride differs from the visible width.
	///
	/// # Errors
	///
	/// Returns [`ErrorKind::InvalidParam`] without writing anything when `src`
	/// holds fewer than `rows * row_bytes` bytes or the last row would end past
	/// the locked picture: every plane at [`pitch`](Self::pitch), with planar
	/// 4:2:0 chroma rows at half the pitch, rounded up.
	pub fn write_rows(
		&mut self,
		dst_offset: usize,
		dst_stride: usize,
		src: &[u8],
		row_bytes: usize,
		rows: usize,
	) -> Result<(), EncodeError> {
		let invalid = |reason: &str| EncodeError::new(ErrorKind::InvalidParam, Some(reason.into()));
		let Some(last) = rows.checked_sub(1) else {
			return Ok(());
		};
		let src_len = rows.checked_mul(row_bytes);
		if src_len.is_none_or(|len| src.len() < len) {
			return Err(invalid("source shorter than rows * row_bytes"));
		}
		let end = last
			.checked_mul(dst_stride)
			.and_then(|start| start.checked_add(dst_offset))
			.and_then(|start| start.checked_add(row_bytes));
		if end.is_none_or(|end| end > self.len) {
			return Err(invalid("rows end past the locked buffer"));
		}
		for row in 0..rows {
			let src_row = &src[row * row_bytes..][..row_bytes];
			// SAFETY: the lock maps `len` writable bytes at `data_ptr` until it drops,
			// and the check above keeps every row within them; `src` is a separate
			// Rust slice, so the ranges cannot overlap.
			unsafe {
				src_row
					.as_ptr()
					.copy_to_nonoverlapping(self.data_ptr.add(dst_offset + row * dst_stride), row_bytes);
			}
		}
		Ok(())
	}
}

impl Drop for BufferLock<'_> {
	fn drop(&mut self) {
		let _ = unsafe { (self.buffer.encoder.api.unlock_input_buffer)(self.buffer.encoder.ptr, self.buffer.ptr) }
			.result(&self.buffer.encoder);
	}
}

/// Abstraction around the output bitstream buffer that
/// is used as the output of the encoding.
///
/// The buffer is automatically destroyed when dropped. It shares its session's
/// driver handle, which is not thread-safe, so it cannot leave its thread:
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::Bitstream>();
/// ```
#[derive(Debug)]
pub struct Bitstream {
	pub(crate) ptr: *mut c_void,
	pub(crate) encoder: Rc<Encoder>,
}

impl Bitstream {
	/// Lock the output bitstream.
	///
	/// Read the encoded bytes through [`BitstreamLock::data`].
	///
	/// This function will block until a lock is acquired.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#retrieving-encoded-output).
	///
	/// # Errors
	///
	/// Could error if we run out of memory.
	pub fn lock(&mut self) -> Result<BitstreamLock<'_>, EncodeError> {
		// Lock bitstream.
		let mut lock_bitstream_buffer_params = NV_ENC_LOCK_BITSTREAM {
			version: NV_ENC_LOCK_BITSTREAM_VER,
			outputBitstream: self.ptr,
			..Default::default()
		};
		unsafe { (self.encoder.api.lock_bitstream)(self.encoder.ptr, &mut lock_bitstream_buffer_params) }
			.result(&self.encoder)?;

		let data_ptr = lock_bitstream_buffer_params.bitstreamBufferPtr.cast::<u8>();
		let data_size = lock_bitstream_buffer_params.bitstreamSizeInBytes as usize;
		// SAFETY: the driver keeps the output valid until the unlock `BitstreamLock` performs on drop.
		let Some(data) = (unsafe { locked_data(data_ptr, data_size) }) else {
			// The caller never receives a lock to drop, so unlock here.
			let _ = unsafe { (self.encoder.api.unlock_bitstream)(self.encoder.ptr, self.ptr) }.result(&self.encoder);
			return Err(EncodeError::new(
				ErrorKind::InvalidPtr,
				Some("the driver locked a non-empty bitstream at a null address".into()),
			));
		};

		Ok(BitstreamLock {
			bitstream: self,
			data,
			picture_type: lock_bitstream_buffer_params.pictureType,
		})
	}

	/// Give up a bitstream the driver may still write: leak its handle, but
	/// release its encoder reference so the session can still be destroyed.
	pub(crate) fn abandon(self) {
		let this = ManuallyDrop::new(self);
		// SAFETY: read once from a value whose destructor never runs.
		drop(unsafe { ptr::read(&this.encoder) });
	}
}

impl Drop for Bitstream {
	fn drop(&mut self) {
		let _ =
			unsafe { (self.encoder.api.destroy_bitstream_buffer)(self.encoder.ptr, self.ptr) }.result(&self.encoder);
	}
}

/// The bytes the driver locked, empty for an empty output. `None` for a null
/// address with a nonzero size, which no slice can describe.
///
/// # Safety
///
/// A non-null `ptr` must be valid for reads of `len` bytes for `'a`.
unsafe fn locked_data<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
	if len == 0 {
		// An empty output may come with a null address, which a slice must not hold.
		return Some(&[]);
	}
	if ptr.is_null() {
		return None;
	}
	Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// An RAII lock on the output bitstream buffer.
///
/// This type is created via [`Bitstream::lock`].
/// The purpose of this type is similar to [`std::sync::MutexGuard`] -
/// it automatically unlocks the buffer when the lock goes out of scope.
#[derive(Debug)]
pub struct BitstreamLock<'a> {
	bitstream: &'a Bitstream,
	data: &'a [u8],
	pub(super) picture_type: NV_ENC_PIC_TYPE,
}

impl BitstreamLock<'_> {
	/// Getter for the data contained in the output bitstream.
	#[must_use]
	pub fn data(&self) -> &[u8] {
		self.data
	}
}

impl Drop for BitstreamLock<'_> {
	fn drop(&mut self) {
		let _ =
			unsafe { (self.bitstream.encoder.api.unlock_bitstream)(self.bitstream.encoder.ptr, self.bitstream.ptr) }
				.result(&self.bitstream.encoder);
	}
}

/// An external resource registered with one session.
///
/// The Encoder API exposes a way to use input buffers allocated externally,
/// for example through CUDA or OpenGL. Register the allocation once, then
/// [`map`](Self::map) it for each encode: registration is the expensive half,
/// and NVENC forbids touching the allocation only while it is mapped.
///
/// The resource is unregistered, and only then its owner released, once both
/// it and any mapping a session still holds for more input have dropped. The external buffer memory should still be properly destroyed
/// by the client.
///
/// Like the session it belongs to, it cannot leave its thread:
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::RegisteredResource<()>>();
/// ```
#[derive(Debug)]
pub struct RegisteredResource<T> {
	registration: Rc<Registration<Rc<Encoder>, T>>,
	pitch: u32,
}

impl<T> RegisteredResource<T> {
	/// Map the resource for one [`Session::encode_picture`]. It is unmapped when
	/// the returned input drops, which [`Submission::finish`](super::Submission::finish)
	/// hands back once NVENC has finished reading it; write the allocation only
	/// while it is unmapped.
	///
	/// Mapping waits for CUDA work on the default stream to finish; work on any
	/// other stream must be synchronized first.
	///
	/// # Errors
	///
	/// Could error if the driver cannot map the resource; the registration
	/// stays usable. Errors with [`ErrorKind::InvalidCall`](super::ErrorKind::InvalidCall)
	/// if an earlier mapping was never unmapped, because it was forgotten,
	/// abandoned, or failed to unmap: NVENC may still hold it, so the
	/// registration is retired and its allocation must not be written again.
	pub fn map(&mut self) -> Result<MappedResource<'_, T>, EncodeError> {
		let pitch = self.pitch;
		Ok(MappedResource {
			mapped: self.registration.map()?,
			pitch,
		})
	}
}

/// A [`RegisteredResource`] mapped for one encode, unmapped on drop.
#[derive(Debug)]
pub struct MappedResource<'a, T> {
	mapped: Mapped<'a, Rc<Encoder>, T>,
	pitch: u32,
}

impl<T> MappedResource<'_, T> {
	/// Unmap now, reporting a failure that dropping would swallow.
	///
	/// # Errors
	///
	/// Could error if the driver cannot unmap the resource. NVENC may then
	/// still hold it, so the registration and its allocation are leaked and
	/// the allocation must not be written again.
	pub fn unmap(self) -> Result<(), EncodeError> {
		self.mapped.unmap()
	}
}

/// A registered external resource plus the owner keeping its allocation alive.
#[derive(Debug)]
struct Registration<A: ResourceApi, T> {
	reg_ptr: *mut c_void,
	api: A,
	// Dropped only once the resource is unregistered.
	marker: ManuallyDrop<T>,
	/// Set before a mapping is handed out and cleared only once it unmaps, so a
	/// mapping that never does (forgotten, abandoned, or failed) leaves the
	/// registration and the owner of its memory leaked rather than released.
	mapped: Cell<bool>,
}

impl<A: ResourceApi, T> Registration<A, T> {
	/// Register `marker`'s allocation. A failed registration holds nothing, so
	/// `marker` is released.
	fn new(api: A, marker: T, params: &mut NV_ENC_REGISTER_RESOURCE) -> Result<Self, EncodeError> {
		let reg_ptr = api.register_resource(params)?;
		Ok(Self {
			reg_ptr,
			api,
			marker: ManuallyDrop::new(marker),
			mapped: Cell::new(false),
		})
	}

	/// Shared ownership lets a session holding the mapping keep the
	/// registration alive past the caller's handle.
	fn map(self: &Rc<Self>) -> Result<Mapped<'_, A, T>, EncodeError> {
		if self.mapped.get() {
			return Err(EncodeError::new(
				ErrorKind::InvalidCall,
				Some("an earlier mapping was never unmapped".into()),
			));
		}
		let map_ptr = self.api.map_input_resource(self.reg_ptr)?;
		self.mapped.set(true);
		Ok(Mapped {
			registration: self,
			map_ptr,
		})
	}
}

/// Unmaps one mapping of a registration, for a session holding it with the
/// registration's type erased.
trait Unmap {
	/// A failed unmap leaves the registration marked mapped: unregistering or
	/// freeing it could release memory NVENC still holds.
	fn unmap(&self, map_ptr: *mut c_void) -> Result<(), EncodeError>;
}

impl<A: ResourceApi, T> Unmap for Registration<A, T> {
	fn unmap(&self, map_ptr: *mut c_void) -> Result<(), EncodeError> {
		self.api.unmap_input_resource(map_ptr)?;
		self.mapped.set(false);
		Ok(())
	}
}

/// Unregister the external resource once its last owner drops.
impl<A: ResourceApi, T> Drop for Registration<A, T> {
	fn drop(&mut self) {
		// NVENC may still read a mapping that never unmapped.
		if self.mapped.get() {
			return;
		}
		// NVENC may still refer to an allocation it failed to unregister, so
		// leak its owner rather than free it.
		if self.api.unregister_resource(self.reg_ptr).is_ok() {
			// SAFETY: dropped once, here, and never touched again.
			unsafe { ManuallyDrop::drop(&mut self.marker) };
		}
	}
}

/// One mapping of a [`Registration`].
#[derive(Debug)]
struct Mapped<'a, A: ResourceApi, T> {
	registration: &'a Rc<Registration<A, T>>,
	map_ptr: *mut c_void,
}

impl<A: ResourceApi, T> Mapped<'_, A, T> {
	/// Give up a mapping the driver may still be reading: never unmap it, so the
	/// registration stays marked mapped and is never unregistered or released.
	fn abandon(self) {
		std::mem::forget(self);
	}

	fn unmap(self) -> Result<(), EncodeError> {
		let mut this = ManuallyDrop::new(self);
		this.release()
	}

	fn release(&mut self) -> Result<(), EncodeError> {
		self.registration.unmap(self.map_ptr)
	}
}

impl<A: ResourceApi, T> Drop for Mapped<'_, A, T> {
	fn drop(&mut self) {
		let _ = self.release();
	}
}

// `'static` because the session holds the registration with its type erased.
impl<T: 'static> sealed::Input for MappedResource<'_, T> {
	fn abandon(self) {
		self.mapped.abandon();
	}

	// The mapping borrows the caller's handle, so the session takes its own
	// share of the registration, keeping it alive until the mapping unmaps.
	fn hold(self) -> sealed::HeldInput {
		let this = ManuallyDrop::new(self.mapped);
		sealed::HeldInput::Mapping(HeldMapping {
			registration: this.registration.clone(),
			map_ptr: this.map_ptr,
		})
	}
}

/// A mapping the driver still reads, sharing ownership of its [`Registration`]
/// so that whichever of it and the caller's handle drops last unregisters it.
pub struct HeldMapping {
	registration: Rc<dyn Unmap>,
	map_ptr: *mut c_void,
}

impl std::fmt::Debug for HeldMapping {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("HeldMapping")
			.field("map_ptr", &self.map_ptr)
			.finish_non_exhaustive()
	}
}

impl HeldMapping {
	/// Never unmap, so the registration stays retired and its owner leaks, but
	/// release this share so the encoder reference and session can still go.
	fn abandon(self) {
		let this = ManuallyDrop::new(self);
		// SAFETY: read once from a value whose destructor never runs.
		drop(unsafe { ptr::read(&this.registration) });
	}
}

/// Dropped only from a [`HeldPicture`](sealed::HeldPicture) the driver is done
/// with: unmap, letting the registration map again or unregister once its last
/// owner drops; a failed unmap keeps it retired.
impl Drop for HeldMapping {
	fn drop(&mut self) {
		let _ = self.registration.unmap(self.map_ptr);
	}
}

impl<T: 'static> EncoderInput for MappedResource<'_, T> {
	fn pitch(&self) -> u32 {
		self.pitch
	}

	fn handle(&mut self) -> *mut c_void {
		self.mapped.map_ptr
	}

	fn encoder(&self) -> &Rc<Encoder> {
		&self.mapped.registration.api
	}
}

#[cfg(test)]
mod test;
