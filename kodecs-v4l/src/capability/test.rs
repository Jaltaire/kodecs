use std::mem;

use super::*;

fn query(capabilities: u32, device_caps: u32) -> Flags {
	let cap = v4l2_capability {
		capabilities,
		device_caps,
		..unsafe { mem::zeroed() }
	};
	Capabilities::from(cap).capabilities
}

#[test]
fn per_node_caps_win_when_reported() {
	let device = (Flags::VIDEO_CAPTURE | Flags::VIDEO_OUTPUT | Flags::DEVICE_CAPS).bits();
	let node = (Flags::VIDEO_CAPTURE | Flags::STREAMING).bits();
	assert_eq!(query(device, node), Flags::VIDEO_CAPTURE | Flags::STREAMING);
}

/// A driver without DEVICE_CAPS leaves `device_caps` unset, which must not
/// read as a node with no capabilities.
#[test]
fn device_caps_fall_back_without_the_flag() {
	let device = (Flags::VIDEO_CAPTURE | Flags::STREAMING).bits();
	assert_eq!(query(device, 0), Flags::VIDEO_CAPTURE | Flags::STREAMING);
}
