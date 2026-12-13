use std::{cell::RefCell, rc::Rc};

use super::{Dispatching, destroy, drain};

type Log = Rc<RefCell<Vec<&'static str>>>;

fn push(log: &Log, entry: &'static str) -> impl FnOnce() + 'static {
	let log = log.clone();
	move || log.borrow_mut().push(entry)
}

#[test]
fn destroys_queued_in_nested_callbacks_run_in_drop_order() {
	let log = Log::default();
	{
		let _outer = Dispatching::enter();
		destroy(push(&log, "a"));
		{
			let _inner = Dispatching::enter();
			let nested = log.clone();
			// A destroy whose events run a callback that queues another.
			destroy(move || {
				nested.borrow_mut().push("b");
				let _callback = Dispatching::enter();
				destroy(push(&nested, "d"));
			});
		}
		destroy(push(&log, "c"));
	}
	assert!(log.borrow().is_empty(), "nothing runs inside a callback");
	drain();
	assert_eq!(*log.borrow(), ["a", "b", "c", "d"]);
}

#[test]
fn destroy_outside_callbacks_runs_queued_ones_first() {
	let log = Log::default();
	{
		let _callback = Dispatching::enter();
		destroy(push(&log, "queued"));
	}
	destroy(push(&log, "now"));
	assert_eq!(*log.borrow(), ["queued", "now"]);
}
