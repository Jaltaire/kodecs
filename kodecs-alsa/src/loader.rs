use crate::alsa::Symbols;
use std::{
	ffi::{OsStr, OsString},
	sync::OnceLock,
};

/// Failure to open libasound or resolve a required symbol.
#[derive(Debug, Clone, thiserror::Error)]
#[error("libasound unavailable ({reason})")]
pub struct LoadError {
	reason: String,
}

const DEFAULT_PATH: &str = "libasound.so.2";

/// The first library selection and its outcome, cached for the process, failures included.
struct Selection {
	path: OsString,
	table: std::result::Result<Symbols, LoadError>,
}

static SELECTION: OnceLock<Selection> = OnceLock::new();

/// Select `path` if the slot is empty, else return the earlier selection.
fn select<'a>(slot: &'a OnceLock<Selection>, path: &OsStr) -> &'a Selection {
	// Both callers select the ALSA ABI. The table owns the library for its lifetime.
	slot.get_or_init(|| Selection {
		path: path.to_owned(),
		table: unsafe { Symbols::new(path) }.map_err(|error| {
			// libloading's Display says only "dlopen failed"; the loader message is its source.
			let reason = match std::error::Error::source(&error) {
				Some(source) => format!("{error}: {source}"),
				None => error.to_string(),
			};
			LoadError { reason }
		}),
	})
}

/// Use the earlier selection, or the default soname when there is none.
fn current(slot: &OnceLock<Selection>) -> Result<&Symbols, LoadError> {
	select(slot, OsStr::new(DEFAULT_PATH))
		.table
		.as_ref()
		.map_err(Clone::clone)
}

/// Select `path`, failing when another path was selected first.
fn load_with<'a>(slot: &'a OnceLock<Selection>, path: &OsStr) -> Result<&'a Symbols, LoadError> {
	let selection = select(slot, path);
	if selection.path != path {
		return Err(LoadError {
			reason: format!(
				"the process already selected {:?}, so {path:?} was not loaded",
				selection.path
			),
		});
	}
	selection.table.as_ref().map_err(Clone::clone)
}

pub(crate) fn api() -> Result<&'static Symbols, LoadError> {
	current(&SELECTION)
}

pub(crate) fn loaded() -> &'static Symbols {
	api().expect("an ALSA handle owns a previously loaded library")
}

/// Probe for the runtime library and all required symbols.
///
/// This loads `libasound.so.2` unless [`load_from`] selected a path first.
pub fn load() -> Result<(), LoadError> {
	api().map(|_| ())
}

/// Load libasound from `path`, such as an absolute Nix store path where no soname lookup finds it.
///
/// The process loads one library and caches the first selection, a failed one included.
/// Call this before any other function, [`load`] included: a later call with a different path
/// fails instead of silently keeping the earlier library, so a failed `load()` probe is
/// not followed by a `load_from` fallback.
///
/// # Safety
///
/// `path` must be a trusted, ABI-compatible libasound: loading runs its initializers, and the
/// safe PCM functions call its symbols by name without checking their signatures.
pub unsafe fn load_from(path: impl AsRef<OsStr>) -> Result<(), LoadError> {
	load_with(&SELECTION, path.as_ref()).map(|_| ())
}

#[cfg(test)]
mod test;
