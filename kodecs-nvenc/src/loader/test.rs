use super::*;

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn missing_library_keeps_the_loader_message() {
	static SLOT: OnceLock<libloading::Library> = OnceLock::new();
	let Err(LoadError::Library { reason }) = (unsafe { open(&SLOT, &["/dev/null/missing-libnvidia.so"]) }) else {
		panic!("a missing library must fail to load");
	};
	// dlerror() names the path again after libloading's generic message.
	assert!(
		reason.starts_with("/dev/null/missing-libnvidia.so: dlopen failed: /dev/null/missing-libnvidia.so"),
		"{reason}"
	);
	assert!(SLOT.get().is_none());
}

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn missing_symbol_keeps_the_loader_message() {
	static SLOT: OnceLock<libloading::Library> = OnceLock::new();
	// SAFETY: libc is already loaded and has safe initializers.
	let library = unsafe { open(&SLOT, &["libc.so.6"]) }.expect("libc");
	let Err(LoadError::Symbol { name, reason }) =
		(unsafe { symbol::<unsafe extern "C" fn()>(library, "kodecs_missing_symbol") })
	else {
		panic!("a missing symbol must fail to resolve");
	};
	assert_eq!(name, "kodecs_missing_symbol");
	assert!(
		reason.contains(": ") && reason.contains("kodecs_missing_symbol"),
		"{reason}"
	);
	// A second open reuses the library the slot owns.
	assert!(std::ptr::eq(unsafe { open(&SLOT, &[]) }.unwrap(), library));
}
