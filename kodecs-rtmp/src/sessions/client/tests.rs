use super::*;
use crate::amf0::{self, Amf0Value};
use crate::chunk_io::{ChunkDeserializer, ChunkSerializer};
use crate::messages::{MessagePayload, RtmpMessage, UserControlEvent};
use crate::sessions::FourCcSupport;
use bytes::Bytes;
use bytes::BytesMut;
use std::collections::HashMap;

const TEST_STREAM_KEY: &str = "abcd";

#[test]
fn can_send_connect_request() {
	let tc_url = "rtmp://1.2.3.4:1935/app";
	let mut config = ClientSessionConfig::new();
	config.tc_url = Some(tc_url.into());
	let mut session = ClientSession::new(config.clone());

	let result = session
		.request_connection("test".into(), Duration::from_millis(1501))
		.unwrap();
	let (responses, _) = split_results(&mut ChunkDeserializer::new(), vec![result]);
	let [
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object: Amf0Value::Object(properties),
				additional_arguments,
			},
		),
	] = &responses[..]
	else {
		panic!("expected one command, got {responses:?}");
	};
	assert_eq!((payload.timestamp.value, payload.message_stream_id), (1501, 0));
	assert_eq!(command_name, "connect");
	assert_ne!(*transaction_id, 0.0);
	assert!(additional_arguments.is_empty());
	for (name, value) in [
		("app", Amf0Value::Utf8String("test".into())),
		("objectEncoding", Amf0Value::Number(0.0)),
		("flashVer", Amf0Value::Utf8String(config.flash_version)),
		("tcUrl", Amf0Value::Utf8String(tc_url.into())),
	] {
		assert_eq!(properties.get(name), Some(&value), "{name}");
	}
}

#[test]
fn connect_result_capabilities_come_from_the_command_object() {
	let payload = RtmpMessage::Amf0Command {
		command_name: "_result".into(),
		transaction_id: 1.0,
		command_object: Amf0Value::Null,
		additional_arguments: vec![object([
			("capsEx", Amf0Value::Number(1.0)),
			("videoFourCcInfoMap", object([])),
		])],
	}
	.into_message_payload(RtmpTimestamp::new(0), 0)
	.unwrap();
	assert_connect_result(&payload, None, None);
}

#[test]
fn connect_result_distinguishes_absent_and_empty_fourcc_advertisements() {
	let absent = [Amf0Value::Null, Amf0Value::Undefined];
	let list = Amf0Value::StrictArray(vec![Amf0Value::Utf8String("hvc1".into())]);
	let supported = Some(FourCcSupport {
		any: false,
		fourccs: vec![*b"hvc1"],
	});
	assert_connect_properties(object([("fourCcList", list.clone())]), supported.clone(), None);
	for value in absent {
		assert_connect_properties(
			object([
				("videoFourCcInfoMap", value.clone()),
				("audioFourCcInfoMap", value.clone()),
				("fourCcList", value.clone()),
			]),
			None,
			None,
		);
		assert_connect_properties(
			object([("videoFourCcInfoMap", value), ("fourCcList", list.clone())]),
			supported.clone(),
			None,
		);
	}
	for map in [
		object([]),
		object([("hvc1", Amf0Value::Number(2.0)), ("av01", Amf0Value::Number(0.0))]),
	] {
		assert_connect_properties(
			object([
				("videoFourCcInfoMap", map.clone()),
				("audioFourCcInfoMap", map),
				("fourCcList", list.clone()),
			]),
			Some(FourCcSupport::default()),
			Some(FourCcSupport::default()),
		);
	}
}

#[test]
fn connect_result_uses_final_object_values() {
	for caps_ex in [
		Amf0Value::Number(-1.0),
		Amf0Value::Number(f64::NAN),
		Amf0Value::Boolean(true),
	] {
		use Amf0Value::Number;

		let mut data = amf0::serialize(&vec![Amf0Value::Utf8String("_result".into()), Number(1.0)]).unwrap();
		// Encode the objects directly so both levels can carry duplicate keys.
		data.extend_from_slice(b"\x03\x00\x06capsEx");
		data.extend(amf0::serialize(&vec![Number(3.0)]).unwrap());
		data.extend_from_slice(b"\x00\x06capsEx");
		data.extend(amf0::serialize(&vec![caps_ex]).unwrap());
		data.extend_from_slice(b"\x00\x12videoFourCcInfoMap\x03");
		for (name, value) in [
			("hvc1", Number(4.0)),
			("hvc1", Number(2.0)),
			("av01", Number(2.0)),
			("av01", Number(4.0)),
			("*", Number(4.0)),
			("*", Amf0Value::Null),
			("xyz", Number(4.0)),
			("abcde", Number(4.0)),
		] {
			data.extend_from_slice(&(name.len() as u16).to_be_bytes());
			data.extend_from_slice(name.as_bytes());
			data.extend(amf0::serialize(&vec![value]).unwrap());
		}
		data.extend_from_slice(b"\x00\x00\x09\x00\x00\x09");
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(0),
			type_id: 20,
			message_stream_id: 0,
			data: data.into(),
		};
		assert_connect_result(
			&payload,
			Some(FourCcSupport {
				any: false,
				fourccs: vec![*b"av01"],
			}),
			None,
		);
	}
}

fn object<const N: usize>(properties: [(&str, Amf0Value); N]) -> Amf0Value {
	Amf0Value::Object(
		properties
			.into_iter()
			.map(|(name, value)| (name.into(), value))
			.collect(),
	)
}

fn assert_connect_properties(
	command_object: Amf0Value,
	video_fourccs: Option<FourCcSupport>,
	audio_fourccs: Option<FourCcSupport>,
) {
	let payload = RtmpMessage::Amf0Command {
		command_name: "_result".into(),
		transaction_id: 1.0,
		command_object,
		additional_arguments: vec![],
	}
	.into_message_payload(RtmpTimestamp::new(0), 0)
	.unwrap();
	assert_connect_result(&payload, video_fourccs, audio_fourccs);
}

fn assert_connect_result(
	payload: &MessagePayload,
	video_fourccs: Option<FourCcSupport>,
	audio_fourccs: Option<FourCcSupport>,
) {
	let mut client = ClientSession::new(ClientSessionConfig::new());
	let mut deserializer = ChunkDeserializer::new();
	let request = client
		.request_connection("live".into(), Duration::from_millis(23))
		.unwrap();
	consume_results(&mut deserializer, vec![request]);
	let response = ChunkSerializer::new().serialize(payload, false, false).unwrap();
	let (next, results) = client.handle_input(&response.bytes, Duration::from_millis(57)).unwrap();
	assert!(matches!(next, ClientSessionAny::Connected(_)));
	let (responses, events) = split_results(&mut deserializer, results);
	assert!(matches!(
		responses.as_slice(),
		[
			(window, RtmpMessage::WindowAcknowledgement { .. }),
			(chunk_size, RtmpMessage::SetChunkSize { .. }),
		] if window.timestamp.value == 57 && chunk_size.timestamp.value == 0
	));
	assert_eq!(
		events,
		[ClientSessionEvent::ConnectionRequestAccepted {
			caps_ex: 0,
			video_fourccs,
			audio_fourccs,
		}]
	);
}

#[test]
fn event_raised_when_connect_request_rejected() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(ClientSessionConfig::new());
	let request = session.request_connection("test".into(), Duration::ZERO).unwrap();
	consume_results(&mut deserializer, vec![request]);

	let response = connect_response("_error", "error", "NetConnection.Connect.Failed");
	let (session, _, events) = send(response, 0, 0, session.into(), &mut serializer, &mut deserializer);
	assert!(matches!(session, ClientSessionAny::Disconnected(_)));
	assert_eq!(
		events,
		[ClientSessionEvent::ConnectionRequestRejected {
			code: "NetConnection.Connect.Failed".into(),
			description: "hi".into(),
		}]
	);
}

#[test]
fn successful_connect_sends_window_ack_size_and_chunk_size() {
	let mut config = ClientSessionConfig::new();
	config.chunk_size = 1111;
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let mut session = ClientSession::new(config.clone());
	let request = session.request_connection("test".into(), Duration::ZERO).unwrap();
	consume_results(&mut deserializer, vec![request]);

	let response = connect_response("_result", "status", "NetConnection.Connect.Success");
	let (session, responses, _) = send(response, 0, 0, session.into(), &mut serializer, &mut deserializer);
	assert!(matches!(session, ClientSessionAny::Connected(_)));
	let [
		(window, RtmpMessage::WindowAcknowledgement { size }),
		(_, RtmpMessage::SetChunkSize { size: chunk_size }),
	] = &responses[..]
	else {
		panic!("expected window ack and chunk size, got {responses:?}");
	};
	assert_eq!(window.message_stream_id, 0);
	assert_eq!(*size, config.window_ack_size);
	assert_eq!(*chunk_size, 1111);
}

#[test]
fn active_play_session_raises_events_when_stream_metadata_changes() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
	let session = perform_successful_play_request(session, &mut serializer, &mut deserializer);
	let stream_id = session.stream_id();

	let properties = [
		("width", Amf0Value::Number(1920.0)),
		("height", Amf0Value::Number(1080.0)),
		("videocodecid", Amf0Value::Number(10.0)),
		("videodatarate", Amf0Value::Number(1200.0)),
		("framerate", Amf0Value::Number(30.0)),
		("audiocodecid", Amf0Value::Number(7.0)),
		("audiodatarate", Amf0Value::Number(96.0)),
		("audiosamplerate", Amf0Value::Number(48000.0)),
		("audiosamplesize", Amf0Value::Number(16.0)),
		("audiochannels", Amf0Value::Number(2.0)),
		("stereo", Amf0Value::Boolean(true)),
		("encoder", Amf0Value::Utf8String("Test Encoder".into())),
	];
	let message = RtmpMessage::Amf0Data {
		values: vec![
			Amf0Value::Utf8String("onMetaData".into()),
			Amf0Value::Object(properties.into_iter().map(|(k, v)| (k.into(), v)).collect()),
		],
	};
	let (_, _, events) = send(
		message,
		0,
		stream_id,
		session.into(),
		&mut serializer,
		&mut deserializer,
	);
	let metadata = StreamMetadata {
		video_width: Some(1920),
		video_height: Some(1080),
		video_codec_id: Some(10),
		video_frame_rate: Some(30.0),
		video_bitrate_kbps: Some(1200),
		audio_codec_id: Some(7),
		audio_bitrate_kbps: Some(96),
		audio_sample_rate: Some(48000),
		audio_channels: Some(2),
		audio_is_stereo: Some(true),
		encoder: Some("Test Encoder".into()),
	};
	assert_eq!(events, [ClientSessionEvent::StreamMetadataReceived { metadata }]);
}

#[test]
fn active_play_session_raises_media_events() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
	let session = perform_successful_play_request(session, &mut serializer, &mut deserializer);
	let stream_id = session.stream_id();
	assert_receives_media(stream_id, session.into(), &mut serializer, &mut deserializer);
}

#[test]
fn script_data_the_decoder_cannot_parse_is_reported_and_keeps_the_session() {
	let undecodable: [(u8, &[u8]); 4] = [
		(18, &[0x0b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
		(18, &[0x0c, 0x00, 0x00, 0x00, 0x02, b'h', b'i']),
		(18, &[0x02, 0x00, 0x09, b'x']),
		(15, &[0x00, 0x06, 0x05, b'h', b'i']),
	];
	for (type_id, data) in undecodable {
		let mut deserializer = ChunkDeserializer::new();
		let mut serializer = ChunkSerializer::new();
		let session = ClientSession::new(ClientSessionConfig::new());
		let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
		let session = perform_successful_play_request(session, &mut serializer, &mut deserializer);
		let stream_id = session.stream_id();
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(0),
			type_id,
			message_stream_id: stream_id,
			data: Bytes::copy_from_slice(data),
		};
		let packet = serializer.serialize(&payload, false, false).unwrap();
		let session: ClientSessionAny = session.into();
		let (session, results) = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
		let (_, events) = split_results(&mut deserializer, results);
		assert_eq!(
			events,
			[ClientSessionEvent::UnhandleableAmf0Data {}],
			"type {type_id}: {data:?}"
		);
		assert_receives_media(stream_id, session, &mut serializer, &mut deserializer);
	}
}

#[test]
fn a_command_the_decoder_cannot_parse_still_ends_the_client_session() {
	for type_id in [17, 20] {
		let mut deserializer = ChunkDeserializer::new();
		let mut serializer = ChunkSerializer::new();
		let session = ClientSession::new(ClientSessionConfig::new());
		let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
		let session = perform_successful_play_request(session, &mut serializer, &mut deserializer);
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(0),
			type_id,
			message_stream_id: session.stream_id(),
			data: Bytes::from_static(&[0x0b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
		};
		let packet = serializer.serialize(&payload, false, false).unwrap();
		let session: ClientSessionAny = session.into();
		let result = session.handle_input(&packet.bytes[..], Duration::ZERO);
		assert!(
			result.is_err(),
			"type {type_id}: expected a decode error, got {result:?}"
		);
	}
}

/// Servers may send media before the play's onStatus.
#[test]
fn can_receive_media_before_play_request_is_accepted() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
	let session = request_play(session, &mut serializer, &mut deserializer);
	let stream_id = session.stream_id();
	assert_receives_media(stream_id, session.into(), &mut serializer, &mut deserializer);
}

/// The server's SetChunkSize applies to the chunks after it in the same read, as servers send
/// one before media longer than the default 128-byte chunk.
#[test]
fn a_server_chunk_size_applies_within_the_read() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
	let session = perform_successful_play_request(session, &mut serializer, &mut deserializer);
	let stream_id = session.stream_id();

	let mut input = BytesMut::from(
		&serializer
			.set_max_chunk_size(4096, RtmpTimestamp::new(0))
			.unwrap()
			.bytes[..],
	);
	let video = Bytes::from(vec![7_u8; 3000]);
	let payload = RtmpMessage::VideoData { data: video.clone() }
		.into_message_payload(RtmpTimestamp::new(1234), stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	// One chunk at the new size; at the default it would be 24.
	assert!(packet.bytes.len() < video.len() + 20);
	input.extend_from_slice(&packet.bytes);

	let (_, results) = session.handle_input(&input, Duration::ZERO).unwrap();
	let (_, events) = split_results(&mut deserializer, results);
	assert!(
		matches!(&events[..], [ClientSessionEvent::VideoDataReceived { data, .. }] if *data == video),
		"{events:?}"
	);
}

#[test]
fn stopping_deletes_the_stream() {
	for publishing in [false, true] {
		let mut deserializer = ChunkDeserializer::new();
		let mut serializer = ChunkSerializer::new();
		let session = ClientSession::new(ClientSessionConfig::new());
		let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
		let (stream_id, _connected, packet) = if publishing {
			let session = perform_successful_publish_request(session, &mut serializer, &mut deserializer);
			let stream_id = session.stream_id();
			let (connected, packet) = session.stop_publishing(Duration::ZERO).unwrap();
			(stream_id, connected, packet)
		} else {
			let session = perform_successful_play_request(session, &mut serializer, &mut deserializer);
			let stream_id = session.stream_id();
			let (connected, packet) = session.stop_playback(Duration::ZERO).unwrap();
			(stream_id, connected, packet)
		};

		let (responses, _) = split_results(&mut deserializer, vec![ClientSessionResult::OutboundResponse(packet)]);
		let [(payload, message)] = &responses[..] else {
			panic!("expected one response, got {responses:?}");
		};
		assert_eq!(payload.message_stream_id, stream_id);
		assert_eq!(
			*message,
			RtmpMessage::Amf0Command {
				command_name: "deleteStream".into(),
				transaction_id: 0.0,
				command_object: Amf0Value::Null,
				additional_arguments: vec![Amf0Value::Number(stream_id.into())],
			}
		);
	}
}

#[test]
fn automatically_responds_to_ping_requests() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);

	let message = RtmpMessage::UserControl(UserControlEvent::PingRequest(RtmpTimestamp::new(5230)));
	let payload = message.into_message_payload(RtmpTimestamp::new(6000), 0).unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let (_, results) = session
		.handle_input(&packet.bytes[..], Duration::from_millis(25_001))
		.unwrap();
	let (responses, _) = split_results(&mut deserializer, results);
	assert!(
		matches!(&responses[..], [(payload, RtmpMessage::UserControl(UserControlEvent::PingResponse(echo)))]
			if payload.timestamp.value == 25_001 && *echo == RtmpTimestamp::new(5230)),
		"{responses:?}"
	);
}

#[test]
fn raises_ping_response_and_acknowledgement_events() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);

	let message = RtmpMessage::UserControl(UserControlEvent::PingResponse(RtmpTimestamp::new(5230)));
	let (session, _, events) = send(message, 6000, 0, session.into(), &mut serializer, &mut deserializer);
	assert_eq!(
		events,
		[ClientSessionEvent::PingResponseReceived {
			timestamp: RtmpTimestamp::new(5230)
		}]
	);

	let message = RtmpMessage::Acknowledgement { sequence_number: 1234 };
	let (_, _, events) = send(message, 0, 0, session, &mut serializer, &mut deserializer);
	assert_eq!(
		events,
		[ClientSessionEvent::AcknowledgementReceived { bytes_received: 1234 }]
	);
}

#[test]
fn publisher_can_send_metadata() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
	let mut session = perform_successful_publish_request(session, &mut serializer, &mut deserializer);
	let stream_id = session.stream_id();

	let mut metadata = StreamMetadata::new();
	metadata.video_width = Some(100);
	let result = session.publish_metadata(&metadata, Duration::ZERO).unwrap();
	let (responses, _) = split_results(&mut deserializer, vec![result]);
	let [(payload, message)] = &responses[..] else {
		panic!("expected one response, got {responses:?}");
	};
	assert_eq!(payload.message_stream_id, stream_id);
	assert_eq!(
		*message,
		RtmpMessage::Amf0Data {
			values: vec![
				Amf0Value::Utf8String("@setDataFrame".into()),
				Amf0Value::Utf8String("onMetaData".into()),
				Amf0Value::Object(HashMap::from([("width".into(), Amf0Value::Number(100.0))])),
			]
		}
	);
}

#[test]
fn publisher_can_send_media() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
	let mut session = perform_successful_publish_request(session, &mut serializer, &mut deserializer);
	let stream_id = session.stream_id();

	let data = Bytes::from_static(&[1, 2, 3, 4, 5]);
	let timestamp = RtmpTimestamp::new(1234);
	let video = session.publish_video_data(data.clone(), timestamp, false).unwrap();
	let audio = session.publish_audio_data(data.clone(), timestamp, false).unwrap();
	let (responses, _) = split_results(&mut deserializer, vec![video, audio]);
	let [(video_payload, video), (audio_payload, audio)] = &responses[..] else {
		panic!("expected two responses, got {responses:?}");
	};
	for payload in [video_payload, audio_payload] {
		assert_eq!((payload.message_stream_id, payload.timestamp), (stream_id, timestamp));
	}
	assert_eq!(*video, RtmpMessage::VideoData { data: data.clone() });
	assert_eq!(*audio, RtmpMessage::AudioData { data });
}

/// A remote repeating its Publish.Start leaves the publish running.
#[test]
fn a_repeated_publish_start_is_ignored() {
	let mut deserializer = ChunkDeserializer::new();
	let mut serializer = ChunkSerializer::new();
	let session = ClientSession::new(ClientSessionConfig::new());
	let session = perform_successful_connect(session, &mut serializer, &mut deserializer);
	let session = perform_successful_publish_request(session, &mut serializer, &mut deserializer);
	let stream_id = session.stream_id();

	let payload = on_status("NetStream.Publish.Start")
		.into_message_payload(RtmpTimestamp::new(0), stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let (ClientSessionAny::Publishing(mut session), results) =
		session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap()
	else {
		panic!("expected session to stay Publishing");
	};
	assert!(results.is_empty(), "{results:?}");
	session
		.publish_video_data(Bytes::from_static(&[1]), RtmpTimestamp::new(0), false)
		.unwrap();
}

fn split_results(
	deserializer: &mut ChunkDeserializer,
	results: Vec<ClientSessionResult>,
) -> (Vec<(MessagePayload, RtmpMessage)>, Vec<ClientSessionEvent>) {
	let mut responses = Vec::new();
	let mut events = Vec::new();
	for result in results {
		match result {
			ClientSessionResult::OutboundResponse(packet) => {
				let payload = deserializer.get_next_message(&packet.bytes[..]).unwrap().unwrap();
				let message = payload.decode_for_test().unwrap();
				if let RtmpMessage::SetChunkSize { size } = message {
					deserializer.set_max_chunk_size(size as usize).unwrap()
				}
				responses.push((payload, message));
			}
			ClientSessionResult::RaisedEvent(event) => events.push(event),
			ClientSessionResult::UnhandleableMessageReceived(_) => (),
		}
	}
	(responses, events)
}

fn consume_results(deserializer: &mut ChunkDeserializer, results: Vec<ClientSessionResult>) {
	// Needed to keep the deserializer up to date
	split_results(deserializer, results);
}

/// Sends `message` at `timestamp` on `stream_id` and splits the session's results.
fn send(
	message: RtmpMessage,
	timestamp: u32,
	stream_id: u32,
	session: ClientSessionAny,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> (
	ClientSessionAny,
	Vec<(MessagePayload, RtmpMessage)>,
	Vec<ClientSessionEvent>,
) {
	let payload = message
		.into_message_payload(RtmpTimestamp::new(timestamp), stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let (session, results) = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (responses, events) = split_results(deserializer, results);
	(session, responses, events)
}

fn connect_response(command_name: &str, level: &str, code: &str) -> RtmpMessage {
	RtmpMessage::Amf0Command {
		command_name: command_name.into(),
		transaction_id: 1.0,
		command_object: object([
			("fmsVer", Amf0Value::Utf8String("fms".into())),
			("capabilities", Amf0Value::Number(31.0)),
		]),
		additional_arguments: vec![object([
			("level", Amf0Value::Utf8String(level.into())),
			("code", Amf0Value::Utf8String(code.into())),
			("description", Amf0Value::Utf8String("hi".into())),
			("objectEncoding", Amf0Value::Number(0.0)),
		])],
	}
}

fn on_status(code: &str) -> RtmpMessage {
	RtmpMessage::Amf0Command {
		command_name: "onStatus".into(),
		transaction_id: 0.0,
		command_object: Amf0Value::Null,
		additional_arguments: vec![object([
			("level", Amf0Value::Utf8String("status".into())),
			("code", Amf0Value::Utf8String(code.into())),
			("description", Amf0Value::Utf8String("hi".into())),
		])],
	}
}

fn perform_successful_connect(
	mut session: ClientSession<Disconnected>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> ClientSession<Connected> {
	let request = session.request_connection("test".into(), Duration::ZERO).unwrap();
	consume_results(deserializer, vec![request]);
	let response = connect_response("_result", "status", "NetConnection.Connect.Success");
	let (session, _, events) = send(response, 0, 0, session.into(), serializer, deserializer);
	assert!(
		matches!(events[..], [ClientSessionEvent::ConnectionRequestAccepted { .. }]),
		"{events:?}"
	);
	let ClientSessionAny::Connected(session) = session else {
		panic!("expected Connected");
	};
	session
}

/// Answers the `createStream` that `request` sent and returns the updated session, stream ID,
/// and the session's responses.
fn create_stream(
	request: ClientSessionResult,
	session: ClientSession<Connected>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> (ClientSessionAny, u32, Vec<(MessagePayload, RtmpMessage)>) {
	let (responses, _) = split_results(deserializer, vec![request]);
	let [
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id,
				command_object: Amf0Value::Null,
				additional_arguments,
			},
		),
	] = &responses[..]
	else {
		panic!("expected one command, got {responses:?}");
	};
	assert_eq!((command_name.as_str(), payload.message_stream_id), ("createStream", 0));
	assert!(additional_arguments.is_empty());

	let stream_id = 7;
	let message = RtmpMessage::Amf0Command {
		command_name: "_result".into(),
		transaction_id: *transaction_id,
		command_object: Amf0Value::Null,
		additional_arguments: vec![Amf0Value::Number(stream_id.into())],
	};
	let (session, responses, _) = send(message, 0, 0, session.into(), serializer, deserializer);
	(session, stream_id, responses)
}

/// Requests playback up to the play command, without the server accepting it.
fn request_play(
	mut session: ClientSession<Connected>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> ClientSession<PlayRequested> {
	let request = session
		.request_playback(TEST_STREAM_KEY.into(), Duration::ZERO)
		.unwrap();
	let (session, stream_id, responses) = create_stream(request, session, serializer, deserializer);
	let [(control, buffer), (play_payload, play)] = &responses[..] else {
		panic!("expected buffer length and play, got {responses:?}");
	};
	assert_eq!(control.message_stream_id, 0);
	assert_eq!(
		*buffer,
		RtmpMessage::UserControl(UserControlEvent::SetBufferLength {
			stream_id,
			buffer_length: ClientSessionConfig::new().playback_buffer_length_ms,
		})
	);
	assert_eq!(play_payload.message_stream_id, stream_id);
	assert_eq!(
		*play,
		RtmpMessage::Amf0Command {
			command_name: "play".into(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Utf8String(TEST_STREAM_KEY.into())],
		}
	);
	let ClientSessionAny::PlayRequested(session) = session else {
		panic!("expected PlayRequested");
	};
	assert_eq!(session.stream_id(), stream_id);
	session
}

fn perform_successful_play_request(
	session: ClientSession<Connected>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> ClientSession<Playing> {
	let session = request_play(session, serializer, deserializer);
	let stream_id = session.stream_id();
	let response = on_status("NetStream.Play.Start");
	let (session, _, events) = send(response, 0, stream_id, session.into(), serializer, deserializer);
	assert_eq!(events, [ClientSessionEvent::PlaybackRequestAccepted]);
	let ClientSessionAny::Playing(session) = session else {
		panic!("expected Playing");
	};
	session
}

fn perform_successful_publish_request(
	mut session: ClientSession<Connected>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> ClientSession<Publishing> {
	let request = session
		.request_publishing(TEST_STREAM_KEY.into(), PublishMode::Live, Duration::ZERO)
		.unwrap();
	let (session, stream_id, responses) = create_stream(request, session, serializer, deserializer);
	let [(payload, publish)] = &responses[..] else {
		panic!("expected a publish command, got {responses:?}");
	};
	assert_eq!(payload.message_stream_id, stream_id);
	assert_eq!(
		*publish,
		RtmpMessage::Amf0Command {
			command_name: "publish".into(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![
				Amf0Value::Utf8String(TEST_STREAM_KEY.into()),
				Amf0Value::Utf8String("live".into()),
			],
		}
	);

	let response = on_status("NetStream.Publish.Start");
	let (session, _, events) = send(response, 0, stream_id, session, serializer, deserializer);
	assert_eq!(events, [ClientSessionEvent::PublishRequestAccepted]);
	let ClientSessionAny::Publishing(session) = session else {
		panic!("expected Publishing");
	};
	session
}

fn assert_receives_media(
	stream_id: u32,
	session: ClientSessionAny,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) {
	let data = Bytes::from_static(&[1, 2, 3, 4, 5]);
	let timestamp = RtmpTimestamp::new(1234);
	let message = RtmpMessage::VideoData { data: data.clone() };
	let (session, _, events) = send(message, 1234, stream_id, session, serializer, deserializer);
	assert_eq!(
		events,
		[ClientSessionEvent::VideoDataReceived {
			data: data.clone(),
			timestamp
		}]
	);
	let message = RtmpMessage::AudioData { data: data.clone() };
	let (_, _, events) = send(message, 1234, stream_id, session, serializer, deserializer);
	assert_eq!(events, [ClientSessionEvent::AudioDataReceived { data, timestamp }]);
}
