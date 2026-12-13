use std::{
	cell::{Cell, RefCell},
	ptr::NonNull,
	rc::Rc,
};

use super::*;
use crate::{
	safe::mock,
	sys::nvEncodeAPI::{NV_ENC_CONFIG, NV_ENC_PIC_TYPE},
};

#[derive(Debug, Default, PartialEq, Eq)]
struct Calls {
	register: usize,
	map: usize,
	unmap: usize,
	unregister: usize,
}

#[derive(Debug)]
struct TestApi {
	calls: RefCell<Calls>,
	mapped: Cell<bool>,
	owner_alive: Rc<Cell<bool>>,
	map_error: Option<ErrorKind>,
	unmap_error: Option<ErrorKind>,
	unregister_error: Option<ErrorKind>,
}

impl TestApi {
	fn new(owner_alive: Rc<Cell<bool>>) -> Self {
		Self {
			calls: RefCell::new(Calls::default()),
			mapped: Cell::new(false),
			owner_alive,
			map_error: None,
			unmap_error: None,
			unregister_error: None,
		}
	}

	fn handle() -> *mut c_void {
		std::ptr::NonNull::<u8>::dangling().as_ptr().cast()
	}

	fn assert_owner_alive(&self) {
		assert!(
			self.owner_alive.get(),
			"input owner was dropped before cleanup finished"
		);
	}
}

impl ResourceApi for &TestApi {
	fn register_resource(&self, _params: &mut NV_ENC_REGISTER_RESOURCE) -> Result<*mut c_void, EncodeError> {
		self.assert_owner_alive();
		self.calls.borrow_mut().register += 1;
		Ok(TestApi::handle())
	}

	fn map_input_resource(&self, _registered: *mut c_void) -> Result<*mut c_void, EncodeError> {
		self.assert_owner_alive();
		self.calls.borrow_mut().map += 1;
		match self.map_error {
			Some(kind) => Err(EncodeError::new(kind, None)),
			None => {
				self.mapped.set(true);
				Ok(TestApi::handle())
			}
		}
	}

	fn unmap_input_resource(&self, _mapped: *mut c_void) -> Result<(), EncodeError> {
		self.assert_owner_alive();
		self.calls.borrow_mut().unmap += 1;
		match self.unmap_error {
			Some(kind) => Err(EncodeError::new(kind, None)),
			None => {
				self.mapped.set(false);
				Ok(())
			}
		}
	}

	fn unregister_resource(&self, _registered: *mut c_void) -> Result<(), EncodeError> {
		self.assert_owner_alive();
		assert!(!self.mapped.get(), "unregistered a resource that is still mapped");
		self.calls.borrow_mut().unregister += 1;
		match self.unregister_error {
			Some(kind) => Err(EncodeError::new(kind, None)),
			None => Ok(()),
		}
	}
}

#[derive(Debug)]
struct Owner(Rc<Cell<bool>>);

impl Drop for Owner {
	fn drop(&mut self) {
		assert!(self.0.replace(false), "input owner dropped more than once");
	}
}

fn setup() -> (Owner, Rc<Cell<bool>>) {
	let alive = Rc::new(Cell::new(true));
	(Owner(alive.clone()), alive)
}

fn register(api: &TestApi, owner: Owner) -> Result<Rc<Registration<&TestApi, Owner>>, EncodeError> {
	let mut params = NV_ENC_REGISTER_RESOURCE::default();
	Registration::new(api, owner, &mut params).map(Rc::new)
}

/// A lock at a null address is refused and unlocked, and the buffer it was
/// probing for destroyed.
#[test]
fn input_lock_refuses_a_null_address() {
	let session = mock::session(NV_ENC_CONFIG::default());
	let error = session.create_input_buffer().expect_err("a null lock was accepted");
	assert_eq!(error.kind(), ErrorKind::InvalidPtr);
	assert_eq!(
		mock::driver(|driver| driver.calls.clone()),
		["create_input", "lock_input", "unlock_input", "destroy_input"]
	);
}

/// A format without a known plane layout is refused before the driver
/// allocates anything.
#[test]
fn input_buffer_refuses_an_unlisted_format() {
	let init = crate::EncoderInitParams::new(crate::sys::nvEncodeAPI::GUID::default(), 4, 2);
	let session = mock::encoder()
		.start_session(NV_ENC_BUFFER_FORMAT(0x7fff_0000), init)
		.unwrap();
	mock::driver(|driver| driver.calls.clear());
	let error = session
		.create_input_buffer()
		.expect_err("an unknown layout was accepted");
	assert_eq!(error.kind(), ErrorKind::UnsupportedParam);
	assert!(mock::driver(|driver| driver.calls.is_empty()));
}

/// A picture type newer than the headers passes through as a plain value.
#[test]
fn output_lock_reports_an_unlisted_picture_type() {
	let session = mock::session(NV_ENC_CONFIG::default());
	let mut output = session.create_output_bitstream().unwrap();
	mock::driver(|driver| driver.picture_type = NV_ENC_PIC_TYPE(0x7fff_0000));
	let lock = output.lock().unwrap();
	assert_eq!(lock.picture_type, NV_ENC_PIC_TYPE(0x7fff_0000));
	assert_eq!(lock.data(), []);
}

/// The pitch a submission reports is the one NVENC chose, even before the
/// caller ever locks the buffer.
#[test]
fn new_input_reports_the_driver_pitch() {
	let mut frame = [0u8; 18];
	let session = mock::session(NV_ENC_CONFIG::default());
	mock::driver(|driver| driver.input = Some((NonNull::from(&mut frame).cast(), 6)));
	let buffer = session.create_input_buffer().unwrap();
	assert_eq!(EncoderInput::pitch(&buffer), 6);
	drop(buffer);
}

/// `write_rows` writes only within the locked 4x2 NV12 picture, and refuses
/// anything that would reach past it or read past its source.
#[test]
fn write_rows_stays_within_the_locked_picture() {
	// Pitch 6: two luma rows and one chroma row, plus a guard byte.
	let mut frame = [0u8; 19];
	let session = mock::session(NV_ENC_CONFIG::default());
	mock::driver(|driver| driver.input = Some((NonNull::from(&mut frame).cast(), 6)));
	let mut buffer = session.create_input_buffer().unwrap();
	{
		let mut lock = buffer.lock().unwrap();
		assert_eq!((lock.pitch(), lock.len), (6, 18));
		lock.write_rows(0, 6, &[1; 8], 4, 2).unwrap();
		lock.write_rows(12, 6, &[2; 6], 6, 1).unwrap();
		lock.write_rows(0, 6, &[], 4, 0).unwrap();

		let refused = [
			// One byte past the chroma row.
			(13, 6, [3; 6].as_slice(), 6, 1),
			// A stride that pushes the last row out.
			(0, 7, &[3; 18], 6, 3),
			// A source shorter than the rows it should fill.
			(0, 6, &[3; 7], 4, 2),
			// Offsets that overflow.
			(usize::MAX, 6, &[3; 4], 4, 1),
			(0, usize::MAX, &[3; 8], 4, 2),
		];
		for (offset, stride, src, row_bytes, rows) in refused {
			let error = lock
				.write_rows(offset, stride, src, row_bytes, rows)
				.expect_err("an out-of-bounds write was accepted");
			assert_eq!(error.kind(), ErrorKind::InvalidParam);
		}
	}
	drop(buffer);
	assert_eq!(frame, [1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 0, 0, 2, 2, 2, 2, 2, 2, 0]);
}

#[test]
fn frame_len_follows_nvenc_plane_layout() {
	type F = NV_ENC_BUFFER_FORMAT;
	// Planar 4:2:0 chroma rows are half the pitch and half the rows, rounded up.
	assert_eq!(frame_len(F::NV_ENC_BUFFER_FORMAT_IYUV, 5, 3), Some(15 + 2 * 3 * 2));
	assert_eq!(frame_len(F::NV_ENC_BUFFER_FORMAT_YV12, 4, 2), Some(8 + 2 * 2));
	assert_eq!(frame_len(F::NV_ENC_BUFFER_FORMAT_NV12, 4, 3), Some(12 + 8));
	assert_eq!(frame_len(F::NV_ENC_BUFFER_FORMAT_YUV420_10BIT, 8, 2), Some(16 + 8));
	assert_eq!(frame_len(F::NV_ENC_BUFFER_FORMAT_YUV444, 4, 2), Some(24));
	assert_eq!(frame_len(F::NV_ENC_BUFFER_FORMAT_ARGB, 16, 2), Some(32));
	assert_eq!(frame_len(F::NV_ENC_BUFFER_FORMAT_UNDEFINED, 4, 2), None);
	// A format newer than these headers is refused, not undefined behavior.
	assert_eq!(frame_len(NV_ENC_BUFFER_FORMAT(0x7fff_0000), 4, 2), None);
	assert_eq!(frame_len(F::NV_ENC_BUFFER_FORMAT_YUV444, u32::MAX, u32::MAX), None);
}

#[test]
fn locked_data_never_builds_a_slice_from_null() {
	// An empty output may carry any address; a null one still reads as empty.
	assert_eq!(unsafe { locked_data(ptr::null(), 0) }, Some(&[][..]));
	assert_eq!(unsafe { locked_data(ptr::null(), 4) }, None);
	let bytes = [1u8, 2, 3];
	assert_eq!(unsafe { locked_data(bytes.as_ptr(), 3) }, Some(&bytes[..]));
	assert_eq!(unsafe { locked_data(bytes.as_ptr(), 0) }, Some(&[][..]));
}

#[test]
fn one_registration_serves_every_mapping() {
	let (owner, alive) = setup();
	let api = TestApi::new(alive.clone());

	let registration = register(&api, owner).expect("registration should succeed");
	for _ in 0..3 {
		drop(registration.map().expect("mapping should succeed"));
		assert!(!api.mapped.get(), "each mapping is released before the next");
	}
	assert!(alive.get());
	drop(registration);

	assert!(!alive.get(), "owner should be released after destruction");
	assert_eq!(
		*api.calls.borrow(),
		Calls {
			register: 1,
			map: 3,
			unmap: 3,
			unregister: 1,
		}
	);
}

#[test]
fn mapping_failure_keeps_the_registration() {
	let (owner, alive) = setup();
	let mut api = TestApi::new(alive.clone());
	api.map_error = Some(ErrorKind::MapFailed);

	let registration = register(&api, owner).expect("registration should succeed");
	let error = registration.map().expect_err("mapping should fail");
	assert_eq!(error.kind(), ErrorKind::MapFailed);
	assert!(alive.get());
	drop(registration);

	assert!(!alive.get(), "owner should be released after unregistering");
	assert_eq!(
		*api.calls.borrow(),
		Calls {
			register: 1,
			map: 1,
			unmap: 0,
			unregister: 1,
		}
	);
}

#[test]
fn failed_unmap_retains_the_owner() {
	let (owner, alive) = setup();
	let mut api = TestApi::new(alive.clone());
	api.unmap_error = Some(ErrorKind::ResourceNotMapped);

	let registration = register(&api, owner).expect("registration should succeed");
	let error = registration
		.map()
		.expect("mapping should succeed")
		.unmap()
		.expect_err("unmapping should fail");
	assert_eq!(error.kind(), ErrorKind::ResourceNotMapped);
	drop(registration);

	assert!(alive.get(), "a possibly mapped allocation must remain owned");
	assert_eq!(
		*api.calls.borrow(),
		Calls {
			register: 1,
			map: 1,
			unmap: 1,
			unregister: 0,
		}
	);
}

#[test]
fn an_abandoned_mapping_retains_the_owner() {
	let (owner, alive) = setup();
	let api = TestApi::new(alive.clone());

	let registration = register(&api, owner).expect("registration should succeed");
	registration.map().expect("mapping should succeed").abandon();
	drop(registration);

	assert!(alive.get(), "an allocation the driver may still read must remain owned");
	assert_eq!(
		*api.calls.borrow(),
		Calls {
			register: 1,
			map: 1,
			unmap: 0,
			unregister: 0,
		}
	);
}

#[test]
fn a_forgotten_mapping_retains_the_owner() {
	let (owner, alive) = setup();
	let api = TestApi::new(alive.clone());

	let registration = register(&api, owner).expect("registration should succeed");
	// Safe code can skip every destructor, so this must not rely on one.
	std::mem::forget(registration.map().expect("mapping should succeed"));
	drop(registration);

	assert!(alive.get(), "an allocation the driver may still read must remain owned");
	assert_eq!(
		*api.calls.borrow(),
		Calls {
			register: 1,
			map: 1,
			unmap: 0,
			unregister: 0,
		}
	);
}

#[test]
fn a_mapping_never_unmapped_refuses_the_next() {
	let (owner, alive) = setup();
	let mut api = TestApi::new(alive.clone());
	api.unmap_error = Some(ErrorKind::ResourceNotMapped);

	let registration = register(&api, owner).expect("registration should succeed");
	std::mem::forget(registration.map().expect("mapping should succeed"));
	let error = registration
		.map()
		.expect_err("a forgotten mapping should refuse the next");
	assert_eq!(error.kind(), ErrorKind::InvalidCall);

	let registration = register(&api, Owner(alive.clone())).expect("registration should succeed");
	registration.map().expect("mapping should succeed").abandon();
	let error = registration
		.map()
		.expect_err("an abandoned mapping should refuse the next");
	assert_eq!(error.kind(), ErrorKind::InvalidCall);

	let registration = register(&api, Owner(alive.clone())).expect("registration should succeed");
	let _ = registration.map().expect("mapping should succeed").unmap();
	let error = registration.map().expect_err("a failed unmap should refuse the next");
	assert_eq!(error.kind(), ErrorKind::InvalidCall);

	assert_eq!(api.calls.borrow().map, 3, "a refused mapping never reaches the driver");
}

#[test]
fn failed_unregister_on_drop_retains_the_owner() {
	let (owner, alive) = setup();
	let mut api = TestApi::new(alive.clone());
	api.unregister_error = Some(ErrorKind::ResourceNotRegistered);

	drop(register(&api, owner).expect("registration should succeed"));

	assert!(alive.get(), "a possibly registered allocation must remain owned");
	assert_eq!(
		*api.calls.borrow(),
		Calls {
			register: 1,
			map: 0,
			unmap: 0,
			unregister: 1,
		}
	);
}
