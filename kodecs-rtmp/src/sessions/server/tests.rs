use super::*;
use crate::amf0;
use crate::amf0::Amf0Value;
use crate::chunk_io::{ChunkDeserializer, ChunkSerializer};
use crate::messages::{
	MessageDeserializationError, MessagePayload, PeerBandwidthLimitType, RtmpMessage, UserControlEvent,
};
use bytes::BytesMut;
use std::collections::HashMap;

const DEFAULT_CHUNK_SIZE: u32 = 1111;
const DEFAULT_PEER_BANDWIDTH: u32 = 2222;
const DEFAULT_WINDOW_ACK_SIZE: u32 = 3333;

const TEST_APP_NAME: &str = "some_app";
const TEST_STREAM_KEY: &str = "stream_key";

#[test]
fn a_connection_request_cannot_be_replaced_while_authorization_is_pending() {
	let (_, mut serializer, session) = common_basic_setup();
	let payload = create_connect_message(TEST_APP_NAME, 0.0);
	let packet = serializer.serialize(&payload, true, false).unwrap();
	let (session, _) = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
	assert!(matches!(session, ServerSessionAny::ConnectRequested(_)));
	let packet = serializer.serialize(&payload, true, false).unwrap();
	assert!(session.handle_input(&packet.bytes, Duration::ZERO).is_err());
}

#[test]
fn publish_and_play_require_the_connections_created_stream() {
	for (name, code) in [
		("publish", "NetStream.Publish.Failed"),
		("play", "NetStream.Play.Failed"),
	] {
		let (mut deserializer, mut serializer, session) = common_basic_setup();
		let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
		let (session, responses, events) = send_command(name, 1, session.into(), &mut serializer, &mut deserializer);
		assert!(matches!(session, ServerSessionAny::Connected(_)));
		assert!(events.is_empty(), "an invalid stream reached authorization");
		verify_is_error(
			&responses,
			5.0,
			1,
			code,
			"create one stream before requesting publish or play",
		);
	}
}

#[test]
fn invalid_stream_arguments_report_a_failure_code() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let mut session = ServerSessionAny::from(session);
	for (name, stream_id, arguments, code, description) in [
		(
			"play",
			stream_id,
			vec![],
			"NetStream.Play.Failed",
			"Invalid play arguments",
		),
		(
			"play",
			stream_id,
			vec![Amf0Value::Null],
			"NetStream.Play.Failed",
			"Invalid play arguments",
		),
		(
			"publish",
			stream_id,
			vec![],
			"NetStream.Publish.BadName",
			"Invalid publish arguments",
		),
		(
			"publish",
			stream_id,
			vec![Amf0Value::Utf8String(TEST_STREAM_KEY.into())],
			"NetStream.Publish.Failed",
			"Invalid publish arguments",
		),
		(
			"publish",
			stream_id + 1,
			vec![Amf0Value::Null, Amf0Value::Utf8String("live".into())],
			"NetStream.Publish.BadName",
			"Invalid publish arguments",
		),
		(
			"publish",
			stream_id,
			vec![
				Amf0Value::Utf8String(TEST_STREAM_KEY.into()),
				Amf0Value::Utf8String("unknown".into()),
			],
			"NetStream.Publish.Failed",
			"Invalid publish mode given",
		),
	] {
		let message = RtmpMessage::Amf0Command {
			command_name: name.into(),
			transaction_id: 5.0,
			command_object: Amf0Value::Null,
			additional_arguments: arguments,
		};
		let payload = message.into_message_payload(RtmpTimestamp::new(0), stream_id).unwrap();
		let packet = serializer.serialize(&payload, false, false).unwrap();
		let (next, results) = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
		session = next;
		assert!(matches!(session, ServerSessionAny::StreamCreated(_)));
		let (responses, events) = split_results(&mut deserializer, results);
		assert!(events.is_empty());
		verify_is_error(&responses, 5.0, stream_id, code, description);
	}
}

#[test]
fn play_before_connect_reports_a_failure_code() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let (session, responses, events) = send_command("play", 7, session.into(), &mut serializer, &mut deserializer);
	assert!(matches!(session, ServerSessionAny::Started(_)));
	assert!(events.is_empty());
	verify_is_error(
		&responses,
		5.0,
		7,
		"NetStream.Play.Failed",
		"Can't play before connecting",
	);
}

#[test]
fn a_stream_has_one_authorization_and_cannot_be_replaced() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, _) = create_active_stream(session, &mut serializer, &mut deserializer);
	let (session, responses, events) =
		send_command("createStream", 0, session.into(), &mut serializer, &mut deserializer);
	assert!(events.is_empty());
	assert!(matches!(&responses[0].1, RtmpMessage::Amf0Command { command_name, .. } if command_name == "_error"));
	let ServerSessionAny::StreamCreated(session) = session else {
		panic!("expected StreamCreated");
	};
	let message = RtmpMessage::Amf0Command {
		command_name: "publish".into(),
		transaction_id: 5.0,
		command_object: Amf0Value::Null,
		additional_arguments: vec![
			Amf0Value::Utf8String(TEST_STREAM_KEY.into()),
			Amf0Value::Utf8String("live".into()),
		],
	};
	let payload = message.into_message_payload(RtmpTimestamp::new(0), 1).unwrap();
	let packet = serializer.serialize(&payload, true, false).unwrap();
	let (mut session, first) = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
	let (_, events) = split_results(&mut deserializer, first);
	assert!(matches!(&events[0], ServerSessionEvent::PublishStreamRequested { .. }));
	for _ in 0..100 {
		let packet = serializer.serialize(&payload, true, false).unwrap();
		let (next, results) = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
		session = next;
		let (responses, events) = split_results(&mut deserializer, results);
		assert!(events.is_empty());
		assert!(matches!(&responses[0].1, RtmpMessage::Amf0Command { command_name, .. } if command_name == "_error"));
	}
	let ServerSessionAny::PublishRequested(session) = session else {
		panic!("expected PublishRequested");
	};
	let (_publishing, _) = session.accept_publish(Duration::ZERO).unwrap();
}

/// A rejected connection answers `_error` with the application's code and ends the session,
/// so nothing the peer sends afterward reaches authorization.
#[test]
fn a_rejected_connection_authorizes_nothing_after() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let payload = create_connect_message(TEST_APP_NAME, 0.0);
	let packet = serializer.serialize(&payload, true, false).unwrap();
	let (session, results) = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
	let (_, events) = split_results(&mut deserializer, results);
	assert!(matches!(events[..], [ServerSessionEvent::ConnectionRequested { .. }]));
	let ServerSessionAny::ConnectRequested(session) = session else {
		panic!("expected ConnectRequested");
	};

	let (completed, results) = session
		.reject_connect("NetConnection.Connect.Rejected", "bad key", Duration::ZERO)
		.unwrap();
	let (responses, events) = split_results(&mut deserializer, results);
	assert!(events.is_empty());
	verify_is_error(&responses, 1.0, 0, "NetConnection.Connect.Rejected", "bad key");

	let mut session = ServerSessionAny::from(completed);
	for (name, stream_id) in [("createStream", 0), ("publish", 1), ("play", 1)] {
		let (next, responses, events) = send_command(name, stream_id, session, &mut serializer, &mut deserializer);
		session = next;
		assert!(matches!(session, ServerSessionAny::Completed(_)));
		assert!(
			events.is_empty(),
			"{name} after a rejected connection raised {events:?}"
		);
		assert!(
			matches!(&responses[..], [(_, RtmpMessage::Amf0Command { command_name, .. })] if command_name == "_error")
		);
	}
}

/// A rejected publish or play answers `_error` on its stream and ends the session, so a retry
/// on the same connection reaches no authorization either.
#[test]
fn a_rejected_stream_request_authorizes_no_retry() {
	for name in ["publish", "play"] {
		let (mut deserializer, mut serializer, session) = common_basic_setup();
		let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
		let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
		let (session, _, events) = send_command(name, stream_id, session.into(), &mut serializer, &mut deserializer);
		assert!(
			matches!(
				events[..],
				[ServerSessionEvent::PublishStreamRequested { .. }] | [ServerSessionEvent::PlayStreamRequested { .. }]
			),
			"expected a {name} request, got {events:?}"
		);

		let (code, completed, results) = match session {
			ServerSessionAny::PublishRequested(s) => {
				let code = "NetStream.Publish.BadName";
				let (c, r) = s.reject_publish(code, "refused", Duration::ZERO).unwrap();
				(code, c, r)
			}
			ServerSessionAny::PlayRequested(s) => {
				let code = "NetStream.Play.StreamNotFound";
				let (c, r) = s.reject_play(code, "refused", Duration::ZERO).unwrap();
				(code, c, r)
			}
			_ => panic!("expected pending stream request"),
		};
		let (responses, _) = split_results(&mut deserializer, results);
		verify_is_error(&responses, 0.0, stream_id, code, "refused");

		let (session, _, events) = send_command(name, stream_id, completed.into(), &mut serializer, &mut deserializer);
		assert!(matches!(session, ServerSessionAny::Completed(_)));
		assert!(events.is_empty(), "a {name} retry after rejection raised {events:?}");
	}
}

/// A peer's SetChunkSize applies to the chunks after it in the same read: OBS sends one right
/// before messages longer than the default 128-byte chunk.
#[test]
fn a_peer_chunk_size_applies_within_the_read() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let session = start_publishing(stream_id, session, &mut serializer, &mut deserializer);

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

	let (session, results) = session.handle_input(&input, Duration::ZERO).unwrap();
	assert!(matches!(session, ServerSessionAny::Publishing(_)));
	let (_, events) = split_results(&mut deserializer, results);
	assert!(
		matches!(&events[..], [ServerSessionEvent::VideoDataReceived { data, .. }] if *data == video),
		"{events:?}"
	);
}

/// Sends the command `name` on `stream_id` with a stream key and the arguments it needs.
fn send_command(
	name: &str,
	stream_id: u32,
	session: ServerSessionAny,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> (
	ServerSessionAny,
	Vec<(MessagePayload, RtmpMessage)>,
	Vec<ServerSessionEvent>,
) {
	let additional_arguments = match name {
		"createStream" => Vec::new(),
		// closeStream names its stream only through the message stream it is sent on.
		"closeStream" => Vec::new(),
		"deleteStream" => vec![Amf0Value::Number(stream_id.into())],
		"publish" => vec![
			Amf0Value::Utf8String(TEST_STREAM_KEY.to_owned()),
			Amf0Value::Utf8String("live".to_owned()),
		],
		_ => vec![Amf0Value::Utf8String(TEST_STREAM_KEY.to_owned())],
	};
	let message = RtmpMessage::Amf0Command {
		command_name: name.to_owned(),
		transaction_id: 5.0,
		command_object: Amf0Value::Null,
		additional_arguments,
	};
	let payload = message.into_message_payload(RtmpTimestamp::new(0), stream_id).unwrap();
	let packet = serializer.serialize(&payload, true, false).unwrap();
	let (session, results) = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
	let (responses, events) = split_results(deserializer, results);
	(session, responses, events)
}

/// Asserts `responses` is one `_error` for `transaction_id` on `stream_id`, carrying `code` and
/// `description`.
fn verify_is_error(
	responses: &[(MessagePayload, RtmpMessage)],
	transaction_id: f64,
	stream_id: u32,
	code: &str,
	description: &str,
) {
	let [
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				transaction_id: id,
				additional_arguments,
				..
			},
		),
	] = responses
	else {
		panic!("expected one command, got {responses:?}");
	};
	assert_eq!(command_name, "_error");
	assert_eq!(*id, transaction_id);
	assert_eq!(payload.message_stream_id, stream_id);
	let [Amf0Value::Object(properties)] = &additional_arguments[..] else {
		panic!("expected a status object, got {additional_arguments:?}");
	};
	assert_eq!(properties.get("level"), Some(&Amf0Value::Utf8String("error".into())));
	assert_eq!(properties.get("code"), Some(&Amf0Value::Utf8String(code.to_owned())));
	assert_eq!(
		properties.get("description"),
		Some(&Amf0Value::Utf8String(description.to_owned()))
	);
}

#[test]
fn new_session_sends_setup_messages() {
	for on_bw_done in [true, false] {
		let mut config = get_basic_config();
		config.send_on_bw_done_message_on_start = on_bw_done;
		let (_, results) = ServerSession::new(config).unwrap();
		let (responses, _) = split_results(&mut ChunkDeserializer::new(), results);
		let messages: Vec<_> = responses.into_iter().map(|(_, message)| message).collect();

		assert!(messages.contains(&RtmpMessage::WindowAcknowledgement {
			size: DEFAULT_WINDOW_ACK_SIZE
		}));
		assert!(messages.contains(&RtmpMessage::SetPeerBandwidth {
			size: DEFAULT_PEER_BANDWIDTH,
			limit_type: PeerBandwidthLimitType::Dynamic
		}));
		assert!(messages.contains(&RtmpMessage::UserControl(UserControlEvent::StreamBegin(0))));
		let bw_done = RtmpMessage::Amf0Command {
			command_name: "onBWDone".into(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: vec![Amf0Value::Number(8192.0)],
		};
		assert_eq!(messages.contains(&bw_done), on_bw_done, "{messages:?}");
	}
}

#[test]
fn can_accept_connection_request() {
	let config = get_basic_config();
	let (mut deserializer, mut serializer, session) = common_setup(&config);

	let payload = create_connect_message(TEST_APP_NAME, 3.0);
	let packet = serializer.serialize(&payload, true, false).unwrap();
	let (session, results) = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
	let (_, events) = split_results(&mut deserializer, results);
	assert!(matches!(events[..], [ServerSessionEvent::ConnectionRequested { .. }]));
	let ServerSessionAny::ConnectRequested(session) = session else {
		panic!("expected ConnectRequested");
	};

	let (_connected, results) = session.accept_connect(Duration::from_millis(2001)).unwrap();
	let (responses, _) = split_results(&mut deserializer, results);
	let [
		(
			payload,
			RtmpMessage::Amf0Command {
				command_name,
				command_object: Amf0Value::Object(properties),
				additional_arguments,
				..
			},
		),
	] = &responses[..]
	else {
		panic!("expected one command, got {responses:?}");
	};
	assert_eq!(command_name, "_result");
	assert_eq!(payload.timestamp.value, 2001);
	assert_eq!(
		properties.get("fmsVer"),
		Some(&Amf0Value::Utf8String(config.fms_version))
	);
	assert_eq!(properties.get("capabilities"), Some(&Amf0Value::Number(31.0)));
	let [Amf0Value::Object(status)] = &additional_arguments[..] else {
		panic!("expected a status object, got {additional_arguments:?}");
	};
	assert_eq!(
		status.get("code"),
		Some(&Amf0Value::Utf8String("NetConnection.Connect.Success".into()))
	);
	// The response echoes the request's object encoding.
	assert_eq!(status.get("objectEncoding"), Some(&Amf0Value::Number(3.0)));
}

#[test]
fn connect_request_reports_the_app_as_sent() {
	for app in ["some_app", "some_app/", "some_app//"] {
		let event = connect_event([("app", Amf0Value::Utf8String(app.into()))]);
		assert!(
			matches!(event, ServerSessionEvent::ConnectionRequested { ref app_name, .. } if app_name == app),
			"{event:?}"
		);
	}
}

#[test]
fn connect_request_reports_tc_url_and_fourcc_list() {
	let ServerSessionEvent::ConnectionRequested {
		tc_url,
		caps_ex,
		video_fourccs,
		audio_fourccs,
		..
	} = connect_event([
		("app", Amf0Value::Utf8String(TEST_APP_NAME.into())),
		(
			"tcUrl",
			Amf0Value::Utf8String("rtmp://demo.cdn.example:1935/some_app".into()),
		),
		("capsEx", Amf0Value::Number(2.0)),
		(
			"fourCcList",
			Amf0Value::StrictArray(vec![
				Amf0Value::Utf8String("hvc1".into()),
				Amf0Value::Utf8String("Opus".into()),
				Amf0Value::Utf8String("hvc1".into()),
			]),
		),
	])
	else {
		panic!("expected a connection request");
	};
	assert_eq!(tc_url.as_deref(), Some("rtmp://demo.cdn.example:1935/some_app"));
	assert_eq!(caps_ex, 2);
	assert_eq!(video_fourccs.fourccs, vec![*b"Opus", *b"hvc1"]);
	assert_eq!(audio_fourccs.fourccs, vec![*b"Opus", *b"hvc1"]);

	// Absent, or an empty string, is `None`: an embedder never routes on "".
	let event = connect_event([("app", Amf0Value::Utf8String(TEST_APP_NAME.into()))]);
	assert!(
		matches!(event, ServerSessionEvent::ConnectionRequested { tc_url: None, .. }),
		"{event:?}"
	);
}

#[test]
fn connect_request_reports_decodable_fourcc_maps() {
	let ServerSessionEvent::ConnectionRequested {
		video_fourccs,
		audio_fourccs,
		..
	} = connect_event([
		("app", Amf0Value::Utf8String(TEST_APP_NAME.into())),
		(
			"videoFourCcInfoMap",
			Amf0Value::Object(HashMap::from([
				("vp09".to_string(), Amf0Value::Number(1.0)),
				("hvc1".to_string(), Amf0Value::Number(4.0)),
			])),
		),
		(
			"audioFourCcInfoMap",
			Amf0Value::Object(HashMap::from([("*".to_string(), Amf0Value::Number(1.0))])),
		),
	])
	else {
		panic!("expected a connection request");
	};
	assert_eq!(video_fourccs.fourccs, vec![*b"vp09"]);
	assert!(audio_fourccs.any);
}

#[test]
fn connect_capabilities_use_final_object_values() {
	for field in ["videoFourCcInfoMap", "audioFourCcInfoMap", "fourCcList"] {
		let (mut deserializer, mut serializer, session) = common_basic_setup();
		let mut data = amf0::serialize(&vec![Amf0Value::Utf8String("connect".into()), Amf0Value::Number(1.0)]).unwrap();
		data.extend_from_slice(b"\x03\x00\x03app\x02\x00\x04live");
		data.extend_from_slice(&(field.len() as u16).to_be_bytes());
		data.extend_from_slice(field.as_bytes());
		data.push(3);
		// Encode entries directly because an owned HashMap cannot represent duplicates.
		let entries = if field == "fourCcList" {
			vec![
				("0", Amf0Value::Utf8String("hvc1".into())),
				("0", Amf0Value::Null),
				("1", Amf0Value::Utf8String("*".into())),
				("1", Amf0Value::Utf8String("Opus".into())),
			]
		} else {
			vec![
				("hvc1", Amf0Value::Number(1.0)),
				("hvc1", Amf0Value::Number(0.0)),
				("vp09", Amf0Value::Number(1.0)),
				("vp09", Amf0Value::Null),
				("Opus", Amf0Value::Number(0.0)),
				("Opus", Amf0Value::Number(1.0)),
				("*", Amf0Value::Number(1.0)),
				("*", Amf0Value::Number(0.0)),
			]
		};
		for (key, value) in entries {
			data.extend_from_slice(&(key.len() as u16).to_be_bytes());
			data.extend_from_slice(key.as_bytes());
			data.extend_from_slice(&amf0::serialize(&vec![value]).unwrap());
		}
		data.extend_from_slice(&[0, 0, 9, 0, 0, 9]);
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(0),
			type_id: 20,
			message_stream_id: 0,
			data: data.into(),
		};
		let packet = serializer.serialize(&payload, true, false).unwrap();
		let (_, results) = session.handle_input(&packet.bytes, Duration::ZERO).unwrap();
		let (_, events) = split_results(&mut deserializer, results);
		let ServerSessionEvent::ConnectionRequested {
			video_fourccs,
			audio_fourccs,
			..
		} = &events[0]
		else {
			panic!("expected connection request");
		};
		for (name, support) in [
			("videoFourCcInfoMap", video_fourccs),
			("audioFourCcInfoMap", audio_fourccs),
		] {
			assert!(!support.any, "{field}");
			let expected = if field == name || field == "fourCcList" {
				vec![*b"Opus"]
			} else {
				vec![]
			};
			assert_eq!(support.fourccs, expected, "{field}");
		}
	}
}

#[test]
fn can_accept_live_publishing_to_requested_stream_key() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);

	let (session, _, events) = send_command("publish", stream_id, session.into(), &mut serializer, &mut deserializer);
	let [
		ServerSessionEvent::PublishStreamRequested {
			ref app_name,
			ref stream_key,
			mode: PublishMode::Live,
		},
	] = events[..]
	else {
		panic!("expected a publish request, got {events:?}");
	};
	assert_eq!(
		(app_name.as_str(), stream_key.as_str()),
		(TEST_APP_NAME, TEST_STREAM_KEY)
	);
	let ServerSessionAny::PublishRequested(session) = session else {
		panic!("expected PublishRequested");
	};

	let (_publishing, results) = session.accept_publish(Duration::ZERO).unwrap();
	let (responses, _) = split_results(&mut deserializer, results);
	let [(begin_payload, begin), (_, status)] = &responses[..] else {
		panic!("expected two responses, got {responses:?}");
	};
	assert_eq!(begin_payload.message_stream_id, 0, "user control travels on stream 0");
	assert_eq!(
		*begin,
		RtmpMessage::UserControl(UserControlEvent::StreamBegin(stream_id))
	);
	verify_is_onstatus(status, "status", "NetStream.Publish.Start");
}

#[test]
fn raises_publish_data_with_its_payload() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let session = start_publishing(stream_id, session, &mut serializer, &mut deserializer);

	let message = RtmpMessage::Amf0Data {
		values: vec![
			Amf0Value::Utf8String("@setDataFrame".into()),
			Amf0Value::Utf8String("onMetaData".into()),
			Amf0Value::Object(HashMap::from([("width".into(), Amf0Value::Number(1920.0))])),
		],
	};
	// The payload arrives as sent, so a relay can repeat it byte for byte.
	let data = message
		.clone()
		.into_message_payload(RtmpTimestamp::new(0), stream_id)
		.unwrap()
		.data;
	let (_, _, events) = send(
		message,
		0,
		stream_id,
		session.into(),
		&mut serializer,
		&mut deserializer,
	);
	assert_eq!(
		events,
		[ServerSessionEvent::DataReceived {
			app_name: TEST_APP_NAME.into(),
			stream_key: TEST_STREAM_KEY.into(),
			data,
			timestamp: RtmpTimestamp::new(0),
		}]
	);
}

/// Script data the AMF0 decoder cannot parse: Date, LongString, and a truncated string.
const UNDECODABLE_DATA: [&[u8]; 3] = [
	&[
		0x02, 0x00, 0x07, b'o', b'n', b'A', b'd', b'C', b'u', b'e', 0x0b, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
	],
	&[0x0c, 0x00, 0x00, 0x00, 0x02, b'h', b'i'],
	&[0x02, 0x00, 0x09, b'x'],
];

#[test]
fn publish_data_the_decoder_cannot_parse_is_raised_raw_and_keeps_the_session() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let mut session: ServerSessionAny = start_publishing(stream_id, session, &mut serializer, &mut deserializer).into();
	for (at, data) in UNDECODABLE_DATA.into_iter().enumerate() {
		let timestamp = RtmpTimestamp::new(100 * (at as u32 + 1));
		let data = Bytes::copy_from_slice(data);
		let (next, events) = send_payload(
			18,
			data.clone(),
			timestamp,
			stream_id,
			session,
			&mut serializer,
			&mut deserializer,
		);
		assert_eq!(
			events,
			[ServerSessionEvent::DataReceived {
				app_name: TEST_APP_NAME.into(),
				stream_key: TEST_STREAM_KEY.into(),
				data,
				timestamp,
			}]
		);
		session = assert_receives_audio(next, stream_id, timestamp.value + 1, &mut serializer, &mut deserializer);
	}
}

#[test]
fn type_15_data_is_never_raised_as_data_and_keeps_the_session() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let mut session: ServerSessionAny = start_publishing(stream_id, session, &mut serializer, &mut deserializer).into();
	// `01 01` is two AMF3 nulls that also decode as an AMF0 Boolean.
	let amf0 = amf0::serialize(&vec![Amf0Value::Utf8String("onCuePoint".into())]).unwrap();
	let payloads: [&[u8]; 3] = [&[0x01, 0x01], &[0x00, 0x06, 0x05, b'h', b'i'], &amf0];
	for (at, data) in payloads.into_iter().enumerate() {
		let timestamp = RtmpTimestamp::new(100 * (at as u32 + 1));
		let data = Bytes::copy_from_slice(data);
		let (next, events) = send_payload(
			15,
			data,
			timestamp,
			stream_id,
			session,
			&mut serializer,
			&mut deserializer,
		);
		assert_eq!(events, [ServerSessionEvent::UnhandleableAmf0Data {}]);
		session = assert_receives_audio(next, stream_id, timestamp.value + 1, &mut serializer, &mut deserializer);
	}
}

#[test]
fn a_command_the_decoder_cannot_parse_still_ends_the_session() {
	for type_id in [17, 20] {
		let (mut deserializer, mut serializer, session) = common_basic_setup();
		let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
		let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
		let session: ServerSessionAny = start_publishing(stream_id, session, &mut serializer, &mut deserializer).into();
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(0),
			type_id,
			message_stream_id: stream_id,
			data: Bytes::from_static(UNDECODABLE_DATA[0]),
		};
		let packet = serializer.serialize(&payload, false, false).unwrap();
		let result = session.handle_input(&packet.bytes[..], Duration::ZERO);
		assert!(
			matches!(
				result,
				Err(ServerSessionError::Codec(CodecError::MessageDecode(
					MessageDeserializationError::Amf0DeserializationError(_)
				)))
			),
			"type {type_id}: expected a decode error, got {result:?}"
		);
	}
}

fn send_payload(
	type_id: u8,
	data: Bytes,
	timestamp: RtmpTimestamp,
	stream_id: u32,
	session: ServerSessionAny,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> (ServerSessionAny, Vec<ServerSessionEvent>) {
	let payload = MessagePayload {
		timestamp,
		type_id,
		message_stream_id: stream_id,
		data,
	};
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let (session, results) = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, events) = split_results(deserializer, results);
	(session, events)
}

fn assert_receives_audio(
	session: ServerSessionAny,
	stream_id: u32,
	timestamp: u32,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> ServerSessionAny {
	let data = Bytes::from_static(&[1, 2, 3]);
	let message = RtmpMessage::AudioData { data: data.clone() };
	let (session, _, events) = send(message, timestamp, stream_id, session, serializer, deserializer);
	assert_eq!(
		events,
		[ServerSessionEvent::AudioDataReceived {
			app_name: TEST_APP_NAME.into(),
			stream_key: TEST_STREAM_KEY.into(),
			data,
			timestamp: RtmpTimestamp::new(timestamp),
		}]
	);
	session
}

#[test]
fn can_receive_media_on_published_stream() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let session = start_publishing(stream_id, session, &mut serializer, &mut deserializer);

	let data = Bytes::from_static(&[1, 2, 3]);
	let (app_name, stream_key) = (TEST_APP_NAME.to_owned(), TEST_STREAM_KEY.to_owned());
	let timestamp = RtmpTimestamp::new(1234);
	let message = RtmpMessage::AudioData { data: data.clone() };
	let (session, _, events) = send(
		message,
		1234,
		stream_id,
		session.into(),
		&mut serializer,
		&mut deserializer,
	);
	assert_eq!(
		events,
		[ServerSessionEvent::AudioDataReceived {
			app_name: app_name.clone(),
			stream_key: stream_key.clone(),
			data: data.clone(),
			timestamp,
		}]
	);
	let message = RtmpMessage::VideoData { data: data.clone() };
	let (_, _, events) = send(message, 1234, stream_id, session, &mut serializer, &mut deserializer);
	assert_eq!(
		events,
		[ServerSessionEvent::VideoDataReceived {
			app_name,
			stream_key,
			data,
			timestamp,
		}]
	);
}

/// Closing a stream ends it whether or not the application has answered its request yet, so
/// a withdrawn request can no longer be accepted.
#[test]
fn closing_or_deleting_a_stream_finishes_it() {
	for answered in [true, false] {
		for (publishing, command) in [
			(true, "deleteStream"),
			(true, "closeStream"),
			(false, "deleteStream"),
			(false, "closeStream"),
		] {
			let (mut deserializer, mut serializer, session) = common_basic_setup();
			let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
			let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
			let session: ServerSessionAny = match (answered, publishing) {
				(true, true) => start_publishing(stream_id, session, &mut serializer, &mut deserializer).into(),
				(true, false) => start_playing(stream_id, session, &mut serializer, &mut deserializer).into(),
				(false, _) => {
					let request = if publishing { "publish" } else { "play" };
					let (session, _, _) =
						send_command(request, stream_id, session.into(), &mut serializer, &mut deserializer);
					session
				}
			};

			let (session, responses, events) =
				send_command(command, stream_id, session, &mut serializer, &mut deserializer);
			assert!(matches!(session, ServerSessionAny::Completed(_)), "{command}");
			assert!(responses.is_empty(), "{command}: {responses:?}");
			let (app_name, stream_key) = (TEST_APP_NAME.to_owned(), TEST_STREAM_KEY.to_owned());
			let expected = if publishing {
				ServerSessionEvent::PublishStreamFinished { app_name, stream_key }
			} else {
				ServerSessionEvent::PlayStreamFinished { app_name, stream_key }
			};
			assert_eq!(events, [expected], "{command}");
		}
	}
}

/// closeStream closes the message stream it arrives on, whatever its arguments say, and
/// deleteStream needs an exact stream ID.
#[test]
fn close_and_delete_identify_their_stream_exactly() {
	let cases: [(&str, u32, Vec<Amf0Value>); 4] = [
		("closeStream", 0, vec![Amf0Value::Number(1.0)]),
		("deleteStream", 0, vec![Amf0Value::Number(1.5)]),
		("deleteStream", 0, vec![Amf0Value::Number(f64::NAN)]),
		("deleteStream", 0, vec![Amf0Value::Number(4294967297.0)]),
	];
	for (name, message_stream_id, additional_arguments) in cases {
		let (mut deserializer, mut serializer, session) = common_basic_setup();
		let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
		let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
		let session = start_publishing(stream_id, session, &mut serializer, &mut deserializer);
		let message = RtmpMessage::Amf0Command {
			command_name: name.into(),
			transaction_id: 0.0,
			command_object: Amf0Value::Null,
			additional_arguments: additional_arguments.clone(),
		};
		let (session, responses, events) = send(
			message,
			0,
			message_stream_id,
			session.into(),
			&mut serializer,
			&mut deserializer,
		);
		assert!(
			matches!(session, ServerSessionAny::Publishing(_)),
			"{name} {additional_arguments:?} closed the stream"
		);
		assert!(responses.is_empty() && events.is_empty(), "{responses:?} {events:?}");
	}
}

#[test]
fn an_empty_app_name_is_refused() {
	let (_, mut serializer, session) = common_basic_setup();
	let packet = serializer
		.serialize(&create_connect_message("", 0.0), true, false)
		.unwrap();
	assert!(matches!(
		session.handle_input(&packet.bytes, Duration::ZERO),
		Err(ServerSessionError::NoAppNameForConnectionRequest)
	));
}

#[test]
fn a_closed_stream_cannot_publish_a_second_epoch() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let session = start_publishing(stream_id, session, &mut serializer, &mut deserializer);
	let (session, _, _) = send_command(
		"closeStream",
		stream_id,
		session.into(),
		&mut serializer,
		&mut deserializer,
	);
	assert!(matches!(session, ServerSessionAny::Completed(_)));

	let (session, responses, events) = send_command("publish", stream_id, session, &mut serializer, &mut deserializer);
	assert!(matches!(session, ServerSessionAny::Completed(_)));
	assert!(events.is_empty());
	assert!(matches!(&responses[0].1, RtmpMessage::Amf0Command { command_name, .. } if command_name == "_error"));
}

#[test]
fn can_accept_play_command_to_requested_stream_key() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);

	let (session, _, events) = send_command("play", stream_id, session.into(), &mut serializer, &mut deserializer);
	let [
		ServerSessionEvent::PlayStreamRequested {
			ref app_name,
			ref stream_key,
			start_at: PlayStartValue::LiveOrRecorded,
			duration: None,
			reset: false,
			stream_id: requested_stream_id,
		},
	] = events[..]
	else {
		panic!("expected a play request, got {events:?}");
	};
	assert_eq!(
		(app_name.as_str(), stream_key.as_str()),
		(TEST_APP_NAME, TEST_STREAM_KEY)
	);
	assert_eq!(requested_stream_id, stream_id);
	let ServerSessionAny::PlayRequested(session) = session else {
		panic!("expected PlayRequested");
	};

	let (_playing, results) = session.accept_play(Duration::from_millis(200)).unwrap();
	let (responses, _) = split_results(&mut deserializer, results);
	let [
		(begin_payload, begin),
		(reset_payload, reset),
		(start_payload, start),
		(_, sample_access),
		(_, data_start),
	] = &responses[..]
	else {
		panic!("expected five responses, got {responses:?}");
	};
	for payload in [reset_payload, start_payload] {
		assert_eq!(
			(payload.message_stream_id, payload.timestamp),
			(stream_id, RtmpTimestamp::new(200))
		);
	}
	assert_eq!(begin_payload.message_stream_id, 0, "user control travels on stream 0");
	verify_is_onstatus(reset, "status", "NetStream.Play.Reset");
	assert_eq!(
		*begin,
		RtmpMessage::UserControl(UserControlEvent::StreamBegin(stream_id))
	);
	verify_is_onstatus(start, "status", "NetStream.Play.Start");
	assert_eq!(
		*sample_access,
		RtmpMessage::Amf0Data {
			values: vec![
				Amf0Value::Utf8String("|RtmpSampleAccess".into()),
				Amf0Value::Boolean(false),
				Amf0Value::Boolean(false),
			]
		}
	);
	let RtmpMessage::Amf0Data { values } = data_start else {
		panic!("expected onStatus data, got {data_start:?}");
	};
	assert!(
		matches!(&values[..], [Amf0Value::Utf8String(name), Amf0Value::Object(properties)]
			if name == "onStatus"
				&& properties.get("code") == Some(&Amf0Value::Utf8String("NetStream.Data.Start".into()))),
		"{values:?}"
	);
}

#[test]
fn play_request_reports_optional_arguments() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);

	let message = RtmpMessage::Amf0Command {
		command_name: "play".into(),
		transaction_id: 4.0,
		command_object: Amf0Value::Null,
		additional_arguments: vec![
			Amf0Value::Utf8String(TEST_STREAM_KEY.into()),
			Amf0Value::Number(5.0),   // start
			Amf0Value::Number(25.0),  // duration
			Amf0Value::Boolean(true), // reset
		],
	};
	let (session, _, events) = send(
		message,
		0,
		stream_id,
		session.into(),
		&mut serializer,
		&mut deserializer,
	);
	assert!(matches!(session, ServerSessionAny::PlayRequested(_)));
	assert!(
		matches!(
			events[..],
			[ServerSessionEvent::PlayStreamRequested {
				start_at: PlayStartValue::StartTimeInSeconds(5),
				duration: Some(25),
				reset: true,
				..
			}]
		),
		"{events:?}"
	);
}

#[test]
fn can_send_metadata_to_playing_stream() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let mut session = start_playing(stream_id, session, &mut serializer, &mut deserializer);

	let metadata = StreamMetadata {
		audio_bitrate_kbps: Some(100),
		audio_channels: Some(101),
		audio_codec_id: Some(7),
		audio_is_stereo: Some(true),
		audio_sample_rate: Some(103),
		encoder: Some("104".to_string()),
		video_bitrate_kbps: Some(105),
		video_codec_id: Some(10),
		video_frame_rate: Some(107.0),
		video_height: Some(108),
		video_width: Some(109),
	};
	let packet = session.send_metadata(&metadata, Duration::ZERO).unwrap();
	let payload = deserializer.get_next_message(&packet.bytes[..]).unwrap().unwrap();

	let properties = [
		("width", Amf0Value::Number(109.0)),
		("height", Amf0Value::Number(108.0)),
		("videocodecid", Amf0Value::Number(10.0)),
		("videodatarate", Amf0Value::Number(105.0)),
		("framerate", Amf0Value::Number(107.0)),
		("audiocodecid", Amf0Value::Number(7.0)),
		("audiodatarate", Amf0Value::Number(100.0)),
		("audiosamplerate", Amf0Value::Number(103.0)),
		("audiochannels", Amf0Value::Number(101.0)),
		("stereo", Amf0Value::Boolean(true)),
		("encoder", Amf0Value::Utf8String("104".into())),
	];
	assert_eq!(
		payload.decode_for_test().unwrap(),
		RtmpMessage::Amf0Data {
			values: vec![
				Amf0Value::Utf8String("onMetaData".into()),
				Amf0Value::Object(properties.into_iter().map(|(k, v)| (k.into(), v)).collect()),
			]
		}
	);
}

#[test]
fn can_send_media_to_playing_stream() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let mut session = start_playing(stream_id, session, &mut serializer, &mut deserializer);

	let data = Bytes::from_static(&[1, 2, 3]);
	let timestamp = RtmpTimestamp::new(500);
	let video = session.send_video_data(data.clone(), timestamp, false).unwrap();
	let audio = session.send_audio_data(data.clone(), timestamp, false).unwrap();
	for (packet, expected) in [
		(video, RtmpMessage::VideoData { data: data.clone() }),
		(audio, RtmpMessage::AudioData { data: data.clone() }),
	] {
		let payload = deserializer.get_next_message(&packet.bytes[..]).unwrap().unwrap();
		assert_eq!(payload.timestamp, timestamp);
		assert_eq!(payload.decode_for_test().unwrap(), expected);
	}
}

#[test]
fn automatically_responds_to_ping_requests() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);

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
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);

	let message = RtmpMessage::UserControl(UserControlEvent::PingResponse(RtmpTimestamp::new(5230)));
	let (session, _, events) = send(message, 6000, 0, session.into(), &mut serializer, &mut deserializer);
	assert_eq!(
		events,
		[ServerSessionEvent::PingResponseReceived {
			timestamp: RtmpTimestamp::new(5230)
		}]
	);

	let message = RtmpMessage::Acknowledgement { sequence_number: 1234 };
	let (_, _, events) = send(message, 0, 0, session, &mut serializer, &mut deserializer);
	assert_eq!(
		events,
		[ServerSessionEvent::AcknowledgementReceived { bytes_received: 1234 }]
	);
}

#[test]
fn can_finish_playing_stream() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let (session, stream_id) = create_active_stream(session, &mut serializer, &mut deserializer);
	let session = start_playing(stream_id, session, &mut serializer, &mut deserializer);

	let (_completed, packet) = session.finish_playing(Duration::ZERO).unwrap();
	let payload = deserializer.get_next_message(&packet.bytes[..]).unwrap().unwrap();
	verify_is_onstatus(&payload.decode_for_test().unwrap(), "status", "NetStream.Play.Complete");
}

#[test]
fn sends_ack_after_receiving_window_ack_bytes() {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let session = perform_connection(TEST_APP_NAME, session, &mut serializer, &mut deserializer);
	let message = RtmpMessage::WindowAcknowledgement { size: 100 };
	let (mut session, _, _) = send(message, 0, 0, session.into(), &mut serializer, &mut deserializer);

	for (len, expected) in [(101, true), (1, false), (100, true)] {
		let message = RtmpMessage::VideoData {
			data: vec![1; len].into(),
		};
		let (next, responses, _) = send(message, 0, 0, session, &mut serializer, &mut deserializer);
		session = next;
		let acked = match &responses[..] {
			[] => false,
			[(_, RtmpMessage::Acknowledgement { .. })] => true,
			_ => panic!("unexpected responses {responses:?}"),
		};
		assert_eq!(acked, expected, "after {len} bytes of video");
	}
}

fn get_basic_config() -> ServerSessionConfig {
	ServerSessionConfig {
		chunk_size: DEFAULT_CHUNK_SIZE,
		fms_version: "fms_version".to_string(),
		peer_bandwidth: DEFAULT_PEER_BANDWIDTH,
		window_ack_size: DEFAULT_WINDOW_ACK_SIZE,
		send_on_bw_done_message_on_start: true,
	}
}

fn common_setup(config: &ServerSessionConfig) -> (ChunkDeserializer, ChunkSerializer, ServerSession<Started>) {
	let mut deserializer = ChunkDeserializer::new();
	let serializer = ChunkSerializer::new();
	let (session, initial_results) = ServerSession::new(config.clone()).unwrap();
	consume_results(&mut deserializer, initial_results);
	(deserializer, serializer, session)
}

fn common_basic_setup() -> (ChunkDeserializer, ChunkSerializer, ServerSession<Started>) {
	common_setup(&get_basic_config())
}

fn split_results(
	deserializer: &mut ChunkDeserializer,
	results: Vec<ServerSessionResult>,
) -> (Vec<(MessagePayload, RtmpMessage)>, Vec<ServerSessionEvent>) {
	let mut responses = Vec::new();
	let mut events = Vec::new();
	for result in results {
		match result {
			ServerSessionResult::OutboundResponse(packet) => {
				let payload = deserializer.get_next_message(&packet.bytes[..]).unwrap().unwrap();
				let message = payload.decode_for_test().unwrap();
				if let RtmpMessage::SetChunkSize { size } = message {
					deserializer.set_max_chunk_size(size as usize).unwrap()
				}
				responses.push((payload, message));
			}
			ServerSessionResult::RaisedEvent(event) => events.push(event),
			_ => (),
		}
	}
	(responses, events)
}

fn consume_results(deserializer: &mut ChunkDeserializer, results: Vec<ServerSessionResult>) {
	// Needed to keep the deserializer up to date
	split_results(deserializer, results);
}

/// Sends `message` at `timestamp` on `stream_id` and splits the session's results.
fn send(
	message: RtmpMessage,
	timestamp: u32,
	stream_id: u32,
	session: ServerSessionAny,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> (
	ServerSessionAny,
	Vec<(MessagePayload, RtmpMessage)>,
	Vec<ServerSessionEvent>,
) {
	let payload = message
		.into_message_payload(RtmpTimestamp::new(timestamp), stream_id)
		.unwrap();
	let packet = serializer.serialize(&payload, false, false).unwrap();
	let (session, results) = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (responses, events) = split_results(deserializer, results);
	(session, responses, events)
}

fn create_connect_message(app_name: &str, object_encoding: f64) -> MessagePayload {
	let properties = HashMap::from([
		("app".to_string(), Amf0Value::Utf8String(app_name.to_string())),
		("objectEncoding".to_string(), Amf0Value::Number(object_encoding)),
	]);
	let message = RtmpMessage::Amf0Command {
		command_name: "connect".to_string(),
		transaction_id: 1.0,
		command_object: Amf0Value::Object(properties),
		additional_arguments: vec![],
	};
	message.into_message_payload(RtmpTimestamp::new(0), 0).unwrap()
}

/// Sends a connect command carrying `properties` to a new session and returns its one event.
fn connect_event<const N: usize>(properties: [(&str, Amf0Value); N]) -> ServerSessionEvent {
	let (mut deserializer, mut serializer, session) = common_basic_setup();
	let message = RtmpMessage::Amf0Command {
		command_name: "connect".to_string(),
		transaction_id: 1.0,
		command_object: Amf0Value::Object(properties.into_iter().map(|(k, v)| (k.into(), v)).collect()),
		additional_arguments: vec![],
	};
	let (_, _, mut events) = send(message, 15, 0, session.into(), &mut serializer, &mut deserializer);
	assert_eq!(events.len(), 1, "{events:?}");
	events.remove(0)
}

fn perform_connection(
	app_name: &str,
	session: ServerSession<Started>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> ServerSession<Connected> {
	let payload = create_connect_message(app_name, 0.0);
	let packet = serializer.serialize(&payload, true, false).unwrap();
	let (session, results) = session.handle_input(&packet.bytes[..], Duration::ZERO).unwrap();
	let (_, events) = split_results(deserializer, results);
	assert!(
		matches!(events[..], [ServerSessionEvent::ConnectionRequested { .. }]),
		"expected a connection request, got {events:?}"
	);
	let ServerSessionAny::ConnectRequested(session) = session else {
		panic!("expected ConnectRequested");
	};
	let (connected, results) = session.accept_connect(Duration::ZERO).unwrap();
	consume_results(deserializer, results);
	connected
}

fn create_active_stream(
	session: ServerSession<Connected>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> (ServerSession<StreamCreated>, u32) {
	let (session, responses, _) = send_command("createStream", 0, session.into(), serializer, deserializer);
	let stream_id = match &responses[..] {
		[
			(
				payload,
				RtmpMessage::Amf0Command {
					command_name,
					transaction_id: 5.0,
					command_object: Amf0Value::Null,
					additional_arguments,
				},
			),
		] if command_name == "_result" && payload.message_stream_id == 0 => match additional_arguments[..] {
			[Amf0Value::Number(stream_id)] if stream_id > 0.0 => stream_id as u32,
			_ => panic!("expected a stream id, got {additional_arguments:?}"),
		},
		_ => panic!("expected a createStream result, got {responses:?}"),
	};
	let ServerSessionAny::StreamCreated(session) = session else {
		panic!("expected StreamCreated");
	};
	(session, stream_id)
}

fn start_publishing(
	stream_id: u32,
	session: ServerSession<StreamCreated>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> ServerSession<Publishing> {
	let (session, _, events) = send_command("publish", stream_id, session.into(), serializer, deserializer);
	assert!(
		matches!(events[..], [ServerSessionEvent::PublishStreamRequested { .. }]),
		"expected a publish request, got {events:?}"
	);
	let ServerSessionAny::PublishRequested(session) = session else {
		panic!("expected PublishRequested");
	};
	let (publishing, results) = session.accept_publish(Duration::ZERO).unwrap();
	consume_results(deserializer, results);
	publishing
}

fn start_playing(
	stream_id: u32,
	session: ServerSession<StreamCreated>,
	serializer: &mut ChunkSerializer,
	deserializer: &mut ChunkDeserializer,
) -> ServerSession<Playing> {
	let (session, _, events) = send_command("play", stream_id, session.into(), serializer, deserializer);
	assert!(
		matches!(events[..], [ServerSessionEvent::PlayStreamRequested { .. }]),
		"expected a play request, got {events:?}"
	);
	let ServerSessionAny::PlayRequested(session) = session else {
		panic!("expected PlayRequested");
	};
	let (playing, results) = session.accept_play(Duration::ZERO).unwrap();
	consume_results(deserializer, results);
	playing
}

fn verify_is_onstatus(subject: &RtmpMessage, expected_status: &str, expected_code: &str) {
	let RtmpMessage::Amf0Command {
		command_name,
		transaction_id: 0.0,
		command_object: Amf0Value::Null,
		additional_arguments,
	} = subject
	else {
		panic!("expected an onStatus command, got {subject:?}");
	};
	assert_eq!(command_name, "onStatus");
	let [Amf0Value::Object(properties)] = &additional_arguments[..] else {
		panic!("expected a status object, got {additional_arguments:?}");
	};
	assert_eq!(
		properties.get("level"),
		Some(&Amf0Value::Utf8String(expected_status.to_string()))
	);
	assert_eq!(
		properties.get("code"),
		Some(&Amf0Value::Utf8String(expected_code.to_string()))
	);
	assert!(properties.contains_key("description"));
}

#[test]
fn amf0_nesting_limit() {
	// A bounded stack, so unbounded recursion overflows instead of passing on a large default.
	std::thread::Builder::new()
		.stack_size(2 * 1024 * 1024)
		.spawn(|| {
			// Object, ECMA array, and strict array markers.
			for marker in [3, 8, 10] {
				for depth in [64, 65, 100_000] {
					// AMF0 data, AMF0 command, and their AMF3-labelled forms.
					for type_id in [18, 20, 15, 17] {
						let packet = nested_amf0_packet(marker, depth, type_id);
						let (session, _) = ServerSession::new(ServerSessionConfig::new()).unwrap();
						let result = session.handle_input(&packet, Duration::ZERO);
						let case = format!("marker {marker}, depth {depth}, type {type_id}");
						if depth <= 64 {
							assert!(result.is_ok(), "{case}: {result:?}");
						} else if matches!(type_id, 15 | 18) {
							// Data is raised undecoded, so the limit is the decoder's alone.
							assert!(result.is_ok(), "{case}: {result:?}");
							let payload = ChunkDeserializer::new().get_next_message(&packet).unwrap().unwrap();
							assert!(
								matches!(
									payload.amf0(),
									Err(MessageDeserializationError::Amf0DeserializationError(
										amf0::Amf0DeserializationError::MaxDepthExceeded
									))
								),
								"{case}: expected the decoder's nesting error"
							);
						} else {
							assert!(
								matches!(
									result,
									Err(ServerSessionError::Codec(CodecError::MessageDecode(
										MessageDeserializationError::Amf0DeserializationError(
											amf0::Amf0DeserializationError::MaxDepthExceeded
										)
									)))
								),
								"{case}: expected nesting error, got {result:?}"
							);
						}
					}
				}
			}
		})
		.unwrap()
		.join()
		.unwrap();
}

/// Builds wire bytes directly so preparing the input does not recurse.
fn nested_amf0_packet(marker: u8, depth: usize, type_id: u8) -> Vec<u8> {
	let mut data = amf0::serialize(&vec![Amf0Value::Utf8String("test".into())]).unwrap();
	if type_id == 20 || type_id == 17 {
		data.extend_from_slice(&[0; 9]); // transaction number
	}
	for _ in 0..depth {
		data.push(marker);
		if marker == 8 || marker == 10 {
			data.extend_from_slice(&1u32.to_be_bytes());
		}
		if marker == 3 || marker == 8 {
			data.extend_from_slice(&[0, 1, b'x']);
		}
	}
	data.push(5); // null leaf
	if marker == 3 || marker == 8 {
		for _ in 0..depth {
			data.extend_from_slice(&[0, 0, 9]);
		}
	}
	if type_id == 17 {
		data.insert(0, 0); // AMF0 command labelled AMF3
	}
	let payload = MessagePayload {
		timestamp: RtmpTimestamp::new(0),
		type_id,
		message_stream_id: 0,
		data: Bytes::from(data),
	};
	ChunkSerializer::new()
		.serialize(&payload, true, false)
		.unwrap()
		.bytes
		.to_vec()
}
