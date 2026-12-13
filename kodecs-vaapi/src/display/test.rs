use std::path::Path;

use crate::bindings::VA_STATUS_ERROR_OPERATION_FAILED;
use crate::mock::{Call, Mock, State};
use crate::{Display, OpenDrmDisplayError};

#[test]
fn a_failed_initialize_terminates_the_display() {
	let mock = Mock::new(State {
		initialize: VA_STATUS_ERROR_OPERATION_FAILED as i32,
		..Default::default()
	});
	let Err(err) = Display::open_with(mock.clone(), Path::new("/dev/null")) else {
		panic!("a failed vaInitialize must fail the open");
	};
	assert!(matches!(err, OpenDrmDisplayError::VaInitialize(_)), "{err}");
	assert_eq!(mock.take_calls(), [Call::Initialize, Call::Terminate]);
}

#[test]
fn a_missing_device_reaches_no_driver() {
	let mock = Mock::new(State::default());
	let Err(err) = Display::open_with(mock.clone(), Path::new("/dev/null/renderD128")) else {
		panic!("a missing device must fail the open");
	};
	assert!(matches!(err, OpenDrmDisplayError::DeviceOpen(_)), "{err}");
	assert_eq!(mock.take_calls(), []);
}

#[test]
fn the_last_clone_terminates_the_display_once() {
	let (display, mock) = Mock::open(State::default());
	assert_eq!(mock.take_calls(), [Call::Initialize]);
	let clone = display.clone();
	drop(display);
	assert_eq!(mock.take_calls(), []);
	drop(clone);
	assert_eq!(mock.take_calls(), [Call::Terminate]);
}

#[test]
fn a_display_stays_unwind_safe() {
	fn assert_unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	assert_unwind_safe::<Display>();
	assert_unwind_safe::<crate::Surface<()>>();
}
