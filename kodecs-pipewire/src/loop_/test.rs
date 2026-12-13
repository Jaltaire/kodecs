use std::os::unix::{io::RawFd, prelude::*, process::ExitStatusExt};
use std::process::Command;

use super::LoopRc;
use crate::spa::support::system::IoFlags;

const CHILD: &str = "KODECS_PIPEWIRE_SOURCE_ABORT_CHILD";

struct BadFd;

impl AsRawFd for BadFd {
	fn as_raw_fd(&self) -> RawFd {
		-1
	}
}

/// A source libpipewire cannot create aborts the process with its errno instead of returning
/// into a loop libpipewire left corrupt.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn failed_source_aborts_with_errno() {
	if std::env::var_os(CHILD).is_some() {
		crate::loader::load_test();
		crate::init();
		let loop_ = LoopRc::new(None).unwrap();
		let _source = loop_.add_io(BadFd, IoFlags::IN, |_| ());
		// Reaching here means the failure was not caught; exit cleanly so the parent fails.
		std::process::exit(0);
	}

	let output = Command::new(std::env::current_exe().unwrap())
		.args(["--exact", "loop_::test::failed_source_aborts_with_errno", "--nocapture"])
		.env(CHILD, "1")
		.output()
		.unwrap();
	let stderr = String::from_utf8_lossy(&output.stderr);
	assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{stderr}");
	assert!(
		stderr.contains(&std::io::Error::from_raw_os_error(libc::EBADF).to_string()),
		"{stderr}"
	);
}
