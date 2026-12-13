use crate::bindings::{
	VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK, VA_STATUS_ERROR_INVALID_BUFFER, VA_STATUS_ERROR_INVALID_PARAMETER,
};
use crate::mock::{context, Call, Segment, State};
use crate::{BufferType, MappedCodedBuffer};

#[test]
fn coded_segments_read_in_order_until_unmapped() {
	let (_config, context, mock) = context(State {
		coded: vec![
			Segment::new(0, b"ab"),
			Segment::new(0, b""),
			Segment::new(VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK, b"cde"),
		],
		..Default::default()
	});
	let mut coded = context.create_enc_coded(1024).expect("create a coded buffer");
	let id = coded.id();

	let mapped = MappedCodedBuffer::new(&mut coded).expect("map the coded buffer");
	let segments: Vec<(u32, Vec<u8>)> = mapped.iter().map(|s| (s.status, s.buf.to_vec())).collect();
	assert_eq!(
		segments,
		[
			(0, b"ab".to_vec()),
			(0, vec![]),
			(VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK, b"cde".to_vec())
		]
	);
	drop(mapped);
	drop(coded);
	assert_eq!(
		mock.take_calls(),
		[
			Call::CreateBuffer(id),
			Call::MapBuffer(id),
			Call::UnmapBuffer(id),
			Call::DestroyBuffer(id)
		]
	);
}

#[test]
fn a_segment_without_its_bytes_fails_and_unmaps() {
	let (_config, context, mock) = context(State {
		coded: vec![
			Segment::new(0, b"ab"),
			Segment {
				status: 0,
				size: 4,
				data: None,
			},
		],
		..Default::default()
	});
	let mut coded = context.create_enc_coded(1024).expect("create a coded buffer");
	let id = coded.id();
	mock.take_calls();

	let Err(err) = MappedCodedBuffer::new(&mut coded) else {
		panic!("a null segment of four bytes must fail the map");
	};
	assert_eq!(err.va_status(), VA_STATUS_ERROR_INVALID_BUFFER as i32);
	assert_eq!(mock.take_calls(), [Call::MapBuffer(id), Call::UnmapBuffer(id)]);
}

#[test]
fn a_failed_map_does_not_unmap() {
	let (_config, context, mock) = context(State {
		fail_map: true,
		..Default::default()
	});
	let mut coded = context.create_enc_coded(1024).expect("create a coded buffer");
	let id = coded.id();
	mock.take_calls();

	assert!(MappedCodedBuffer::new(&mut coded).is_err());
	assert_eq!(mock.take_calls(), [Call::MapBuffer(id)]);
}

#[test]
fn a_buffer_is_destroyed_on_drop_and_only_if_created() {
	let (_config, context, mock) = context(State::default());
	let buffer = context
		.create_buffer(BufferType::SliceData(vec![1, 2, 3]))
		.expect("create a buffer");
	let id = buffer.id;
	drop(buffer);
	assert_eq!(mock.take_calls(), [Call::CreateBuffer(id), Call::DestroyBuffer(id)]);

	mock.state().fail_buffers = true;
	assert!(context.create_buffer(BufferType::SliceData(vec![1])).is_err());
	assert_eq!(mock.take_calls(), []);
}

#[test]
fn a_size_past_u32_is_refused_before_libva() {
	let (_config, context, mock) = context(State::default());
	let Err(err) = context.create_enc_coded(usize::MAX) else {
		panic!("a coded buffer past u32::MAX bytes must be refused");
	};
	assert_eq!(err.va_status(), VA_STATUS_ERROR_INVALID_PARAMETER as i32);
	assert_eq!(mock.take_calls(), []);
}

#[test]
fn a_buffer_keeps_its_context_alive() {
	let (_config, context, mock) = context(State::default());
	let context_id = context.id();
	let buffer = context
		.create_buffer(BufferType::SliceData(vec![1]))
		.expect("create a buffer");
	let id = buffer.id;
	drop(context);
	drop(buffer);
	assert_eq!(
		mock.take_calls(),
		[
			Call::CreateBuffer(id),
			Call::DestroyBuffer(id),
			Call::DestroyContext(context_id)
		]
	);
}
