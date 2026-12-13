use std::{cell::RefCell, rc::Rc};

const CHILD: &str = "KODECS_PIPEWIRE_CHANNEL_EMFILE_CHILD";

use super::*;
use crate::{loop_::Timeout, main_loop::MainLoopRc, tests::run};

fn mainloop() -> MainLoopRc {
	crate::loader::load_test();
	crate::init();
	MainLoopRc::new(None).unwrap()
}

#[test]
fn send_fails_after_receiver_drops() {
	let (tx, rx) = channel::<u8>().unwrap();
	tx.send(1).unwrap();
	drop(rx);
	assert_eq!(tx.send(2), Err(2));
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn burst_from_threads_arrives_in_order() {
	const SENDERS: usize = 4;
	const MESSAGES: usize = 10_000;
	let mainloop = mainloop();
	let (tx, rx) = channel::<(usize, usize)>().unwrap();
	let received = Rc::new(RefCell::new(vec![Vec::new(); SENDERS]));
	let _attached = rx.attach(mainloop.loop_(), {
		let (received, mainloop) = (received.clone(), mainloop.downgrade());
		move |(sender, n)| {
			let mut received = received.borrow_mut();
			received[sender].push(n);
			if received.iter().all(|r| r.len() == MESSAGES) {
				mainloop.upgrade().unwrap().quit();
			}
		}
	});
	// No sender waits on the loop, which only starts once they all finish.
	std::thread::scope(|scope| {
		for sender in 0..SENDERS {
			let tx = tx.clone();
			scope.spawn(move || (0..MESSAGES).for_each(|n| tx.send((sender, n)).unwrap()));
		}
	});
	run(&mainloop);
	let expected: Vec<usize> = (0..MESSAGES).collect();
	assert!(received.borrow().iter().all(|r| *r == expected));
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn spurious_wakeup_delivers_nothing() {
	let mainloop = mainloop();
	let (tx, rx) = channel::<u8>().unwrap();
	let received = Rc::new(RefCell::new(Vec::new()));
	let attached = rx.attach(mainloop.loop_(), {
		let received = received.clone();
		move |n| received.borrow_mut().push(n)
	});
	// Another source on the eventfd resets it in the same dispatch, so whichever of the two
	// runs second wakes to nothing; a blocking read there would hang the loop.
	// A loop polls each fd once, so the other source polls a duplicate of the same eventfd.
	let channel = attached.receiver.channel.clone();
	let duplicate = channel.wakeup.try_clone().unwrap();
	let resetter = mainloop
		.loop_()
		.add_io(duplicate, IoFlags::IN, move |_| channel.reset());
	for _ in 0..2 {
		attached.receiver.channel.signal();
		assert_eq!(mainloop.loop_().iterate(Timeout::None), 2);
	}
	assert!(received.borrow().is_empty());
	drop(resetter);

	tx.send(7).unwrap();
	assert_eq!(mainloop.loop_().iterate(Timeout::None), 1);
	assert_eq!(*received.borrow(), [7]);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn callback_sends_to_its_own_channel() {
	let mainloop = mainloop();
	let (tx, rx) = channel::<u32>().unwrap();
	let received = Rc::new(RefCell::new(Vec::new()));
	let _attached = rx.attach(mainloop.loop_(), {
		let (tx, received, mainloop) = (tx.clone(), received.clone(), mainloop.downgrade());
		move |n| {
			received.borrow_mut().push(n);
			match n {
				3 => mainloop.upgrade().unwrap().quit(),
				_ => tx.send(n + 1).unwrap(),
			}
		}
	});
	tx.send(0).unwrap();
	run(&mainloop);
	assert_eq!(*received.borrow(), [0, 1, 2, 3]);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn detached_receiver_keeps_messages() {
	let mainloop = mainloop();
	let (tx, rx) = channel::<u8>().unwrap();
	let received = Rc::new(RefCell::new(Vec::new()));
	let attach = |rx: Receiver<u8>| {
		let received = received.clone();
		rx.attach(mainloop.loop_(), move |n| received.borrow_mut().push(n))
	};
	let rx = attach(rx).deattach();
	tx.send(1).unwrap();
	tx.send(2).unwrap();
	assert_eq!(mainloop.loop_().iterate(Timeout::None), 0);
	let attached = attach(rx);
	assert_eq!(mainloop.loop_().iterate(Timeout::None), 1);
	assert_eq!(*received.borrow(), [1, 2]);
	drop(attached);
	assert_eq!(tx.send(3), Err(3));
}

/// A process at `RLIMIT_NOFILE` gets the errno back instead of a panic. The limit is
/// process-wide, so the child process lowers it, not this test binary's other tests.
#[test]
#[cfg_attr(miri, ignore = "spawns a process and calls setrlimit, which Miri cannot run")]
fn creation_fails_with_errno_at_fd_limit() {
	if std::env::var_os(CHILD).is_some() {
		let limit = libc::rlimit {
			rlim_cur: 0,
			rlim_max: 0,
		};
		// SAFETY: setrlimit reads one live rlimit.
		assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) }, 0);
		let Err(Error::SpaError(error)) = channel::<u8>() else {
			panic!("channel creation did not fail with an errno");
		};
		assert_eq!(error.raw_os_error(), libc::EMFILE);
		return;
	}

	let output = std::process::Command::new(std::env::current_exe().unwrap())
		.args([
			"--exact",
			"channel::test::creation_fails_with_errno_at_fd_limit",
			"--nocapture",
		])
		.env(CHILD, "1")
		.output()
		.unwrap();
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}
