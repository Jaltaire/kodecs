use crate::mock::{Call, Mock, State};
use crate::pool::SurfacePool;
use crate::UsageHint;

#[test]
fn a_returned_surface_is_reused_and_one_past_capacity_destroyed() {
	let (display, mock) = Mock::open(State::default());
	let pool = SurfacePool::new(&display, (64, 64), UsageHint::USAGE_HINT_DECODER, 1);
	mock.take_calls();

	let (first, second) = (pool.alloc().expect("allocate"), pool.alloc().expect("allocate"));
	let (first_id, second_id) = (first.id(), second.id());
	drop(first);
	// The pool keeps one free surface, so the second one returned is destroyed.
	drop(second);
	assert_eq!(
		mock.take_calls(),
		[
			Call::CreateSurface(first_id),
			Call::CreateSurface(second_id),
			Call::DestroySurface(second_id)
		]
	);

	let again = pool.alloc().expect("allocate");
	assert_eq!(again.id(), first_id, "the free surface is reused");
	assert_eq!(pool.allocated.get(), 2);
	assert_eq!(mock.take_calls(), []);
}

#[test]
fn a_surface_outliving_its_pool_is_destroyed() {
	let (display, mock) = Mock::open(State::default());
	let pool = SurfacePool::new(&display, (64, 64), UsageHint::USAGE_HINT_DECODER, 4);
	let loaned = pool.alloc().expect("allocate");
	let id = loaned.id();
	drop(pool);
	mock.take_calls();
	drop(loaned);
	assert_eq!(mock.take_calls(), [Call::DestroySurface(id)]);
}

#[test]
fn a_failed_allocation_is_an_error() {
	let (display, _mock) = Mock::open(State {
		surfaces_left: Some(0),
		..Default::default()
	});
	let pool = SurfacePool::new(&display, (64, 64), UsageHint::USAGE_HINT_DECODER, 4);
	assert!(pool.alloc().is_err());
	assert_eq!(pool.allocated.get(), 0);
}
