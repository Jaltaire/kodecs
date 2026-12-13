use std::sync::OnceLock;

/// An error while loading an NVIDIA video driver API.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum LoadError {
	/// None of the platform's NVIDIA video libraries could be loaded.
	#[error("NVIDIA video library unavailable ({reason})")]
	Library {
		/// The attempted libraries and loader failure.
		reason: String,
	},

	/// A required entry point was absent.
	#[error("NVIDIA entry point {name} unavailable ({reason})")]
	Symbol {
		/// The required entry point.
		name: &'static str,
		/// The loader or driver-table failure.
		reason: String,
	},

	/// The installed driver implements an older NVENC API.
	#[error(
		"NVIDIA driver supports NVENC {supported_major}.{supported_minor}, but {required_major}.{required_minor} is required"
	)]
	UnsupportedVersion {
		/// Required major version.
		required_major: u32,
		/// Required minor version.
		required_minor: u32,
		/// Driver-supported major version.
		supported_major: u32,
		/// Driver-supported minor version.
		supported_minor: u32,
	},

	/// The NVIDIA loader rejected an initialization call.
	#[error("NVENC loader call failed: {0}")]
	Api(#[from] crate::EncodeError),
}

/// Open the first loadable candidate into `slot`, which owns it beside the
/// function table resolved from it, so its symbols stay valid for the process.
///
/// # Safety
///
/// The candidates must be trusted driver libraries with safe initializers.
pub(crate) unsafe fn open(
	slot: &'static OnceLock<libloading::Library>,
	candidates: &[&str],
) -> Result<&'static libloading::Library, LoadError> {
	if let Some(library) = slot.get() {
		return Ok(library);
	}
	let mut failures = Vec::new();
	for &name in candidates {
		match unsafe { libloading::Library::new(name) } {
			Ok(library) => return Ok(slot.get_or_init(|| library)),
			Err(error) => failures.push(format!("{name}: {}", describe(&error))),
		}
	}
	Err(LoadError::Library {
		reason: if failures.is_empty() {
			"no library exists for this platform".to_owned()
		} else {
			failures.join(", ")
		},
	})
}

/// Resolve a symbol whose type and calling convention must match the driver's declaration.
pub(crate) unsafe fn symbol<T: Copy>(
	library: &'static libloading::Library,
	name: &'static str,
) -> Result<T, LoadError> {
	unsafe { library.get::<T>(name.as_bytes()) }
		.map(|symbol| *symbol)
		.map_err(|error| LoadError::Symbol {
			name,
			reason: describe(&error),
		})
}

/// libloading's `Display` says only "dlopen failed"; `dlerror()`'s message is its source.
fn describe(error: &libloading::Error) -> String {
	match std::error::Error::source(error) {
		Some(source) => format!("{error}: {source}"),
		None => error.to_string(),
	}
}

// The tests open Linux libraries by soname.
#[cfg(all(test, target_os = "linux"))]
mod test;
