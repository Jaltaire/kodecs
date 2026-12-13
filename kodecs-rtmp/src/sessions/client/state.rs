use crate::amf0::Amf0Value;
use crate::sessions::PublishMode;
use std::collections::{HashMap, HashSet};

pub(super) enum TransactionPurpose {
	PlayRequest {
		stream_key: String,
	},
	PublishRequest {
		stream_key: String,
		request_type: PublishMode,
	},
}

mod sealed {
	#[expect(
		unnameable_types,
		reason = "sealed typestate trait prevents downstream implementations"
	)]
	pub trait Sealed {}
}

/// Marker trait for the lifecycle state of a [`ClientSession`](super::ClientSession).
pub trait ClientState: sealed::Sealed {
	/// Human-readable state name for error diagnostics.
	const NAME: &'static str;
}

/// Client has not yet connected to an application on the server.
pub struct Disconnected {
	pub(super) connect_request_properties: HashMap<String, Amf0Value>,
	pub(super) pending_connect_transactions: HashSet<u32>,
}

impl Disconnected {
	pub(super) fn new() -> Self {
		Self {
			connect_request_properties: HashMap::new(),
			pending_connect_transactions: HashSet::new(),
		}
	}
}

impl sealed::Sealed for Disconnected {}
impl ClientState for Disconnected {
	const NAME: &'static str = "Disconnected";
}

/// Client has connected to an application on the server and may request playback or publishing.
pub struct Connected {
	pub(super) pending_stream_transactions: HashMap<u32, TransactionPurpose>,
}

impl Connected {
	pub(super) fn new() -> Self {
		Self {
			pending_stream_transactions: HashMap::new(),
		}
	}
}

impl sealed::Sealed for Connected {}
impl ClientState for Connected {
	const NAME: &'static str = "Connected";
}

/// Playback has been requested on an active stream and the client is waiting for `NetStream.Play.Start`.
pub struct PlayRequested {
	pub(super) stream_id: u32,
}

impl sealed::Sealed for PlayRequested {}
impl ClientState for PlayRequested {
	const NAME: &'static str = "PlayRequested";
}

/// Client is actively playing back a stream from the server.
pub struct Playing {
	pub(super) stream_id: u32,
}

impl sealed::Sealed for Playing {}
impl ClientState for Playing {
	const NAME: &'static str = "Playing";
}

/// Publishing has been requested on an active stream and the client is waiting for `NetStream.Publish.Start`.
pub struct PublishRequested {
	pub(super) stream_id: u32,
}

impl sealed::Sealed for PublishRequested {}
impl ClientState for PublishRequested {
	const NAME: &'static str = "PublishRequested";
}

/// Client is actively publishing media to the server.
pub struct Publishing {
	pub(super) stream_id: u32,
}

impl sealed::Sealed for Publishing {}
impl ClientState for Publishing {
	const NAME: &'static str = "Publishing";
}
