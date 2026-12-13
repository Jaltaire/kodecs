use std::sync::OnceLock;

use super::*;

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn a_missing_library_names_itself() {
	let message = load_with(&OnceLock::new(), "/dev/null/missing-libva-drm.so.2")
		.err()
		.expect("a missing library must fail to load")
		.to_string();
	assert!(message.starts_with("dlopen failed: "), "{message}");
	assert!(message.contains("missing-libva-drm.so.2"), "{message}");
}

/// A library lacking a symbol the crate calls fails to load, rather than when the symbol is first called.
#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn a_missing_symbol_fails_the_load() {
	// The test binary itself exports none of libva's symbols.
	let library = libloading::os::unix::Library::this();
	// Safe because the program's own handle runs no initializers.
	let message = load_error(
		unsafe { Va::from_library(library) }
			.err()
			.expect("the test binary has no libva symbols"),
	)
	.to_string();
	assert!(message.starts_with("dlsym failed: "), "{message}");
	assert!(message.contains("vaErrorStr"), "{message}");
}
