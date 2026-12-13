//! Writes the fuzz targets' seeds under the directory given, one subdirectory per target.
//! `just fuzz` runs it before each run.

fn main() {
	let dir = std::env::args_os().nth(1).expect("usage: fuzz-seeds DIR");
	let dir = std::path::Path::new(&dir);
	for (target, name, data) in kodecs_opus_harness::fuzz::seeds() {
		let path = dir.join(target);
		std::fs::create_dir_all(&path).unwrap();
		std::fs::write(path.join(name), data).unwrap();
	}
}
