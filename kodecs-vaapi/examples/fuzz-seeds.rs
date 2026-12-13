//! Write the fuzzer corpus to disk: `fuzz-seeds <dir>` fills `<dir>/<target>/` with one file
//! per seed.
//!
//! `just fuzz` runs this before each session, so the corpus always matches the streams and
//! modes in `kodecs_vaapi::fuzz` rather than whatever was written last.

#[cfg(target_os = "linux")]
fn main() {
	let root = std::env::args().nth(1).expect("usage: fuzz-seeds <dir>");
	let root = std::path::Path::new(&root);

	for (target, _) in kodecs_vaapi::fuzz::TARGETS {
		std::fs::create_dir_all(root.join(target)).expect("could not create the seed directory");
	}

	let seeds = kodecs_vaapi::fuzz::seeds();
	for (index, seed) in seeds.iter().enumerate() {
		let path = root.join(seed.target).join(format!("{index}.bin"));
		std::fs::write(&path, &seed.data).expect("could not write a seed");
	}

	println!("wrote {} seeds to {}", seeds.len(), root.display());
}

/// VA-API, and with it the fuzz module, is Linux-only.
#[cfg(not(target_os = "linux"))]
fn main() {}
