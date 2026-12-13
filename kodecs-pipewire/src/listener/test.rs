//! A hand-built hook list standing in for a PipeWire object's, so these run without libpipewire
//! (and under Miri).

use std::{
	any::Any,
	cell::{Cell, RefCell},
	ffi::c_void,
	ptr,
	rc::Rc,
};

use super::{Registration, dispatch};
use crate::spa::sys::{spa_hook, spa_list};

/// An object's listener list, at a stable heap address that only raw pointers reach, as a C
/// object's would be.
struct List(*mut spa_list);

impl List {
	fn new() -> Self {
		let head = Box::into_raw(Box::new(spa_list {
			next: ptr::null_mut(),
			prev: ptr::null_mut(),
		}));
		// SAFETY: just allocated.
		unsafe {
			(*head).next = head;
			(*head).prev = head;
		}
		Self(head)
	}

	fn is_empty(&self) -> bool {
		// SAFETY: the list head lives until `drop`.
		unsafe { (*self.0).next == self.0 && (*self.0).prev == self.0 }
	}

	/// Link a hook as `spa_hook_list_append` does: zeroed, then appended with its data pointer.
	///
	/// # Safety
	/// `hook` must be live until it unlinks.
	unsafe fn append(&mut self, hook: *mut spa_hook, data: *mut c_void) {
		let head = self.0;
		// SAFETY: the caller's live hook, and this list's live links.
		unsafe {
			*hook = std::mem::zeroed();
			(*hook).cb.data = data;
			let link = &raw mut (*hook).link;
			(*link).prev = (*head).prev;
			(*link).next = head;
			(*(*head).prev).next = link;
			(*head).prev = link;
		}
	}

	/// Emit to the first hook, which must not be touched afterward: its callback may drop it.
	fn emit_first<C>(&self, f: impl FnOnce(&C)) {
		assert!(!self.is_empty());
		// SAFETY: `link` is a hook's first field, and its data pointer the registration's callbacks.
		unsafe {
			let hook = (*self.0).next.cast::<spa_hook>();
			dispatch::<C, _>((*hook).cb.data, f);
		}
	}

	/// Unlink every hook and call its `removed`, as `spa_hook_list_clean` does when an object
	/// destroys its list.
	fn clean(&self) {
		while !self.is_empty() {
			// SAFETY: a linked hook, removed exactly once here.
			unsafe { crate::spa::utils::hook::remove((*self.0).next.cast::<spa_hook>()) };
		}
	}
}

impl Drop for List {
	fn drop(&mut self) {
		// SAFETY: allocated in `new`; every test unlinks its hooks first.
		drop(unsafe { Box::from_raw(self.0) });
	}
}

struct Callbacks {
	/// The listener itself, which a callback may drop.
	slot: Rc<RefCell<Option<Box<dyn Any>>>>,
	calls: Cell<u32>,
}

fn register(list: &mut List, slot: &Rc<RefCell<Option<Box<dyn Any>>>>) -> Registration<(), Callbacks> {
	let callbacks = Callbacks {
		slot: slot.clone(),
		calls: Cell::new(0),
	};
	// SAFETY: the list dispatches with the data pointer it is given, on this thread, and no proxy.
	unsafe { Registration::new((), callbacks, None, |hook, _, data| list.append(hook, data)) }
}

#[test]
fn callback_drops_its_own_listener() {
	let mut list = List::new();
	let slot = Rc::default();
	let registration = register(&mut list, &slot);
	assert!(registration.linked());
	*slot.borrow_mut() = Some(Box::new(registration));

	list.emit_first(|callbacks: &Callbacks| {
		drop(callbacks.slot.borrow_mut().take());
		// The callbacks outlive the listener until the dispatch returns.
		callbacks.calls.set(callbacks.calls.get() + 1);
		assert_eq!(callbacks.calls.get(), 1);
	});
	assert!(list.is_empty());
}

#[test]
fn listener_dropped_after_its_list_is_cleaned() {
	let mut list = List::new();
	let slot = Rc::default();
	let registration = register(&mut list, &slot);
	list.clean();
	assert!(!registration.linked());
	drop(registration);
	assert!(list.is_empty());
}

#[test]
fn owner_removed_runs_once_with_its_data() {
	thread_local! {
		static REMOVED: Cell<u32> = const { Cell::new(0) };
	}
	unsafe extern "C" fn removed(hook: *mut spa_hook) {
		// SAFETY: PipeWire passes the live hook it unlinked.
		assert_eq!(unsafe { (*hook).priv_ }, ptr::without_provenance_mut(7));
		REMOVED.set(REMOVED.get() + 1);
	}

	let mut list = List::new();
	let callbacks = Callbacks {
		slot: Rc::default(),
		calls: Cell::new(0),
	};
	// SAFETY: as in `register`; the owner sets its own `removed` after linking, as a stream does.
	let registration = unsafe {
		Registration::new((), callbacks, None, |hook, _, data| {
			list.append(hook, data);
			(*hook).removed = Some(removed);
			(*hook).priv_ = ptr::without_provenance_mut(7);
		})
	};
	list.clean();
	assert_eq!(REMOVED.get(), 1);
	drop(registration);
	assert_eq!(REMOVED.get(), 1);
	assert!(list.is_empty());
}
