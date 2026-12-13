#![cfg(target_os = "linux")]

#[test]
#[cfg_attr(miri, ignore = "spawns readelf, which Miri cannot run")]
fn no_asound_needed() {
	// Reference the public loader so the binary includes the library dispatch.
	std::hint::black_box(kodecs_alsa::load as fn() -> _);
	let output = std::process::Command::new("readelf")
		.arg("-d")
		.arg(std::env::current_exe().unwrap())
		.output()
		.unwrap();
	assert!(output.status.success());
	let dynamic = String::from_utf8(output.stdout).unwrap();
	assert!(dynamic.lines().any(|line| line.contains("NEEDED")));
	assert!(
		!dynamic
			.lines()
			.any(|line| line.contains("NEEDED") && line.contains("libasound"))
	);
}
