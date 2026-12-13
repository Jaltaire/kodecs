//! These tests use their own slot, never `SELECTION`, so no test depends on the order tests run in.
use super::*;

fn real_path() -> OsString {
	std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND")
}

/// The message of a failed load; `Symbols` is not `Debug`, so `unwrap_err` cannot.
fn failure(result: Result<&Symbols, LoadError>) -> String {
	match result {
		Ok(_) => panic!("the load must fail"),
		Err(error) => error.to_string(),
	}
}

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn missing_library() {
	let slot = OnceLock::new();
	let message = failure(load_with(&slot, OsStr::new("/dev/null/missing-libasound.so.2")));
	assert!(
		message.starts_with("libasound unavailable (dlopen failed: "),
		"{message}"
	);
	assert!(message.contains("missing-libasound.so.2"), "{message}");
}

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn failed_selection_is_cached() {
	let slot = OnceLock::new();
	let missing = OsStr::new("/dev/null/missing-libasound.so.2");
	failure(load_with(&slot, missing));
	// A working path cannot replace a failed first selection, or the implicit default.
	let error = failure(load_with(&slot, &real_path()));
	assert!(error.contains("already selected"), "{error}");
	assert!(error.contains("missing-libasound.so.2"), "{error}");
	let error = failure(current(&slot));
	assert!(error.contains("dlopen failed"), "{error}");
	// The same path repeats its cached result.
	failure(load_with(&slot, missing));
}

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn conflicting_path_is_rejected() {
	let slot = OnceLock::new();
	let path = real_path();
	let first = load_with(&slot, &path).unwrap();
	// The later implicit load keeps the explicit selection instead of opening the default soname.
	assert!(std::ptr::eq(current(&slot).unwrap(), first));
	assert!(std::ptr::eq(load_with(&slot, &path).unwrap(), first));
	let error = failure(load_with(&slot, OsStr::new("/dev/null/other-libasound.so.2")));
	assert!(error.contains("already selected"), "{error}");
	assert!(error.contains("other-libasound.so.2"), "{error}");
}

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn implicit_load_selects_the_default() {
	let slot = OnceLock::new();
	let _ = current(&slot);
	// An absolute path never equals the default soname, so it conflicts whatever the default did.
	let error = failure(load_with(&slot, &real_path()));
	assert!(error.contains("already selected \"libasound.so.2\""), "{error}");
}
