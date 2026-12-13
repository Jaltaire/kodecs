use crate::mock::{Call, Mock, State};
use crate::{VA_FOURCC_NV12, VA_RT_FORMAT_YUV420};

#[test]
fn a_failed_surface_destroys_those_made_before_it() {
	let (display, mock) = Mock::open(State {
		surfaces_left: Some(1),
		..Default::default()
	});
	mock.take_calls();
	let made = display.create_surfaces(
		VA_RT_FORMAT_YUV420,
		Some(VA_FOURCC_NV12),
		64,
		64,
		None,
		vec![(), (), ()],
	);
	assert!(made.is_err());
	let calls = mock.take_calls();
	let [Call::CreateSurface(id), Call::DestroySurface(destroyed)] = calls[..] else {
		panic!("the one surface made must be destroyed: {calls:?}");
	};
	assert_eq!(id, destroyed);
}

#[test]
fn a_surface_keeps_its_display_alive() {
	let (display, mock) = Mock::open(State::default());
	let mut surfaces = display
		.create_surfaces(VA_RT_FORMAT_YUV420, Some(VA_FOURCC_NV12), 64, 64, None, vec![()])
		.expect("create a surface");
	let surface = surfaces.pop().expect("one surface");
	let id = surface.id();
	drop(display);
	drop(surface);
	assert_eq!(
		mock.take_calls(),
		[
			Call::Initialize,
			Call::CreateSurface(id),
			Call::DestroySurface(id),
			Call::Terminate
		]
	);
}

/// The driver reads an imported buffer's descriptor through the attribute pointing at it, which
/// the mock accepts only alongside the DRM PRIME 2 memory type.
#[test]
fn an_imported_dmabuf_hands_the_driver_its_descriptor() {
	use std::os::fd::{AsRawFd, OwnedFd};

	use crate::dmabuf::{drm, DmaBuf, Plane};

	let (display, mock) = Mock::open(State::default());
	let fd = OwnedFd::from(std::fs::File::open("/dev/null").expect("open /dev/null"));
	let raw = fd.as_raw_fd();
	let buffer = DmaBuf {
		drm_format: drm::NV12,
		modifier: 0,
		width: 64,
		height: 48,
		planes: vec![
			Plane { offset: 0, pitch: 64 },
			Plane {
				offset: 64 * 48,
				pitch: 64,
			},
		],
		fd,
		color: None,
	};
	let surface = buffer.import(&display, None).expect("import the buffer");

	let state = mock.state();
	let [imported] = &state.imports[..] else {
		panic!("one descriptor read: {:?}", state.imports);
	};
	assert_eq!(
		(imported.fourcc, imported.width, imported.height),
		(VA_FOURCC_NV12, 64, 48)
	);
	assert_eq!(imported.objects[0].fd, raw);
	assert_eq!(imported.layers[0].num_planes, 2);
	assert_eq!(imported.layers[0].offset[1], 64 * 48);
	drop(state);
	drop(surface);
}
