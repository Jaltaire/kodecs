use crate::amf0::Amf0Value;
use std::collections::HashMap;

mod sealed {
	#[expect(
		unnameable_types,
		reason = "sealed typestate trait prevents downstream implementations"
	)]
	pub trait Sealed {}
}

/// Marker trait for the lifecycle state of a [`ServerSession`](super::ServerSession).
pub trait ServerState: sealed::Sealed {}

/// Initial state before the client sends `connect`.
pub struct Started {
	pub(super) connect_response_properties: HashMap<String, Amf0Value>,
}

impl Started {
	pub(super) fn new() -> Self {
		Self {
			connect_response_properties: HashMap::new(),
		}
	}
}

impl sealed::Sealed for Started {}
impl ServerState for Started {}

/// Client sent `connect`; waiting for [`ServerSession::accept_connect`](super::ServerSession::accept_connect)
/// or [`ServerSession::reject_connect`](super::ServerSession::reject_connect).
pub struct ConnectRequested {
	pub(super) connect_response_properties: HashMap<String, Amf0Value>,
	pub(super) app_name: String,
	pub(super) transaction_id: f64,
	pub(super) object_encoding: f64,
}

impl sealed::Sealed for ConnectRequested {}
impl ServerState for ConnectRequested {}

/// Connection was accepted for `app_name`; waiting for `createStream`.
pub struct Connected {
	pub(super) app_name: String,
}

impl sealed::Sealed for Connected {}
impl ServerState for Connected {}

/// Stream 1 has been created; waiting for `publish` or `play`.
pub struct StreamCreated {
	pub(super) app_name: String,
}

impl sealed::Sealed for StreamCreated {}
impl ServerState for StreamCreated {}

/// Client requested `publish`; waiting for [`ServerSession::accept_publish`](super::ServerSession::accept_publish)
/// or [`ServerSession::reject_publish`](super::ServerSession::reject_publish). A client that closes the stream
/// first withdraws the request, moving the session to [`Completed`].
pub struct PublishRequested {
	pub(super) app_name: String,
	pub(super) stream_key: String,
}

impl sealed::Sealed for PublishRequested {}
impl ServerState for PublishRequested {}

/// Client requested `play`; waiting for [`ServerSession::accept_play`](super::ServerSession::accept_play)
/// or [`ServerSession::reject_play`](super::ServerSession::reject_play). A client that closes the stream
/// first withdraws the request, moving the session to [`Completed`].
pub struct PlayRequested {
	pub(super) app_name: String,
	pub(super) stream_key: String,
}

impl sealed::Sealed for PlayRequested {}
impl ServerState for PlayRequested {}

/// Client is actively publishing media on stream 1.
pub struct Publishing {
	pub(super) app_name: String,
	pub(super) stream_key: String,
}

impl sealed::Sealed for Publishing {}
impl ServerState for Publishing {}

/// Server is actively sending playback media to the client on stream 1.
pub struct Playing {
	pub(super) app_name: String,
	pub(super) stream_key: String,
}

impl sealed::Sealed for Playing {}
impl ServerState for Playing {}

/// Terminal state after a rejection, stream close/delete (a withdrawn request included), or
/// finished playback.
pub struct Completed;

impl sealed::Sealed for Completed {}
impl ServerState for Completed {}
