use crate::sys::{Symbols, pw_loop, pw_stream};
use std::{ffi::OsStr, fmt, sync::OnceLock};

/// Failure to open libpipewire or resolve a required symbol.
#[derive(Debug, Clone)]
pub struct LoadError {
	// A string, not `libloading::Error`, so the loader stays out of the public API.
	reason: String,
}

impl fmt::Display for LoadError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "libpipewire-0.3 unavailable ({})", self.reason)
	}
}

impl std::error::Error for LoadError {}

/// `pw_stream_get_data_loop`, which PipeWire 1.1 added along with per-node data loops.
pub(crate) type StreamGetDataLoop = unsafe extern "C" fn(*mut pw_stream) -> *mut pw_loop;

struct Library {
	symbols: Symbols,
	// Resolved from the library `symbols` owns, so it stays valid as long as they do.
	stream_get_data_loop: Option<StreamGetDataLoop>,
}

type Table = Result<Library, LoadError>;
static TABLE: OnceLock<Table> = OnceLock::new();

fn open(path: &OsStr) -> Result<Library, libloading::Error> {
	// Both callers select the libpipewire-0.3 ABI.
	let library = unsafe { libloading::Library::new(path) }?;
	let stream_get_data_loop = unsafe { library.get::<StreamGetDataLoop>(b"pw_stream_get_data_loop\0") }
		.ok()
		.map(|symbol| *symbol);
	Ok(Library {
		symbols: unsafe { Symbols::from_library(library) }?,
		stream_get_data_loop,
	})
}

fn load_with<'a>(slot: &'a OnceLock<Table>, path: &OsStr) -> Result<&'a Library, LoadError> {
	slot.get_or_init(|| {
		open(path).map_err(|error| {
			// libloading's Display says only "dlopen failed"; the loader message is its source.
			let reason = match std::error::Error::source(&error) {
				Some(source) => format!("{error}: {source}"),
				None => error.to_string(),
			};
			LoadError { reason }
		})
	})
	.as_ref()
	.map_err(Clone::clone)
}

pub(crate) fn api() -> Result<&'static Symbols, LoadError> {
	library().map(|library| &library.symbols)
}

fn library() -> Result<&'static Library, LoadError> {
	load_with(&TABLE, OsStr::new("libpipewire-0.3.so.0"))
}

/// The optional `pw_stream_get_data_loop`, absent before PipeWire 1.1.
pub(crate) fn stream_get_data_loop() -> Option<StreamGetDataLoop> {
	library().ok()?.stream_get_data_loop
}

/// The table behind a live PipeWire object, or a panic naming the missing [`load`] call.
pub(crate) fn loaded() -> &'static Symbols {
	match api() {
		Ok(api) => api,
		#[expect(clippy::panic, reason = "only `load` failing first gets here, a caller bug")]
		Err(e) => panic!("{e}; check kodecs_pipewire::load() first"),
	}
}

/// Probe for the runtime library and all required symbols.
///
/// Constructors that return a [`Result`] fail with [`crate::Error::Load`] when this does,
/// but infallible ones such as [`crate::properties::PropertiesBox::new`] panic, so call
/// this first.
pub fn load() -> Result<(), LoadError> {
	api().map(|_| ())
}

/// Load the library the Nix dev shell names, ahead of any soname lookup.
#[cfg(test)]
pub(crate) fn load_test() {
	let path = std::env::var_os("KODECS_LIBPIPEWIRE").expect("Linux tests require KODECS_LIBPIPEWIRE");
	load_with(&TABLE, &path).unwrap();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
	fn missing_library() {
		let table = OnceLock::new();
		let Err(error) = load_with(&table, OsStr::new("/dev/null/missing-libpipewire-0.3.so.0")) else {
			panic!("loaded a missing library");
		};
		let message = error.to_string();
		assert!(
			message.starts_with("libpipewire-0.3 unavailable (dlopen failed: "),
			"{message}"
		);
		assert!(message.contains("missing-libpipewire-0.3.so.0"), "{message}");
		assert!(table.get().unwrap().is_err());
	}
}
