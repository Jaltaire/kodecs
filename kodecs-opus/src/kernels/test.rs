use super::*;

#[test]
fn scalar_pins_detect_to_baseline() {
	assert_eq!(scalar(Isa::detect), Isa::BASELINE);
	assert_eq!(scalar(|| scalar(Isa::detect)), Isa::BASELINE);
	// Restored after, even when the closure panics.
	let detected = Isa::detect();
	assert!(std::panic::catch_unwind(|| scalar(|| panic!("inside"))).is_err());
	assert_eq!(Isa::detect(), detected);
}
