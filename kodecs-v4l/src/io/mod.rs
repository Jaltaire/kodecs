/// Capture through driver-allocated buffers mapped into this process.
pub mod mmap;

/// The first `vivid` node streaming capture, found by driver name rather than
/// a fixed `/dev/videoN`. A host without one fails the test.
#[cfg(test)]
pub(crate) fn vivid_node() -> crate::Device {
	use crate::capability::Flags;

	let mut nodes = crate::context::enum_devices();
	nodes.sort_by_key(crate::context::Node::index);
	nodes
		.into_iter()
		.find_map(|node| {
			let device = crate::Device::with_path(node.path()).ok()?;
			let caps = device.query_caps().ok()?;
			(caps.driver == "vivid" && caps.capabilities.contains(Flags::VIDEO_CAPTURE | Flags::STREAMING))
				.then_some(device)
		})
		.expect("no vivid node; load it with `sudo modprobe vivid`")
}
