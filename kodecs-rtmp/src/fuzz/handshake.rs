//! The `rtmp_handshake` target: either side of the handshake against hostile bytes or a real peer.

use super::{CAPTURES, Seed, Splits, reads};
use crate::handshake::{Handshake, HandshakeError, HandshakeInProgress, HandshakeStep, PeerType};

/// A packet 1 or 2.
const PACKET_LENGTH: usize = 1536;
/// The bytes each side sends: its version byte, packet 1, and packet 2.
const HANDSHAKE_LENGTH: usize = 1 + 2 * PACKET_LENGTH;
const VERSION: u8 = 3;

/// A handshake driven read by read, from either its first stage or a later one.
pub(super) enum Stage {
	Initial(Handshake),
	InProgress(HandshakeInProgress),
}

impl Stage {
	/// Feed one read, checking that an unfinished handshake holds less than a packet.
	pub(super) fn feed(self, read: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		let step = match self {
			Stage::Initial(handshake) => handshake.process_bytes(read),
			Stage::InProgress(handshake) => handshake.process_bytes(read),
		}?;
		if let HandshakeStep::InProgress { handshake, .. } = &step {
			handshake.assert_bounded();
		}
		Ok(step)
	}
}

/// Either side of the handshake, fed a hostile peer's bytes or a real peer's.
///
/// The first byte's low bit picks the side under test, a server or a client. Its next bit picks
/// the peer: clear feeds the rest of the input as the peer's bytes, and set runs a real peer of
/// the other type, seeded by the byte's remaining bits, that sends the rest of the input once its
/// handshake completes. The second byte seeds how each side's bytes split into reads, with 0
/// keeping each send whole. Returns whether the side under test completed.
pub fn rtmp_handshake(data: &[u8]) -> bool {
	let [mode, split, input @ ..] = data else {
		return false;
	};
	let peer_type = match mode & 1 {
		0 => PeerType::Server,
		_ => PeerType::Client,
	};
	match mode & 2 {
		0 => hostile(peer_type, *split, input),
		_ => with_peer(peer_type, u64::from(mode >> 2), *split, input),
	}
}

/// Feed `input` as the peer's bytes.
fn hostile(peer_type: PeerType, split: u8, input: &[u8]) -> bool {
	let (mut checked, _) = Checked::new(peer_type);
	for read in reads(split, input) {
		match checked.feed(read) {
			Ok((next, _)) => checked = next,
			Err(_) => return false,
		}
	}
	let completed = checked.stage.is_none();
	if completed {
		assert_eq!(
			checked.after,
			input[HANDSHAKE_LENGTH..],
			"the bytes after the handshake changed"
		);
	}
	completed
}

/// Run a real peer, seeded by `seed`, that sends `tail` after its handshake, and check that both
/// sides complete and the side under test hands back exactly `tail`.
fn with_peer(peer_type: PeerType, seed: u64, split: u8, tail: &[u8]) -> bool {
	let (mut checked, mut to_peer) = Checked::new(peer_type);
	let (peer, mut to_checked) = start(
		match peer_type {
			PeerType::Server => PeerType::Client,
			PeerType::Client => PeerType::Server,
		},
		seed,
	);
	let mut peer = Some(peer);
	let mut splits = Splits::new(split);

	while !to_checked.is_empty() || !to_peer.is_empty() {
		if !to_checked.is_empty() {
			let read: Vec<u8> = to_checked.drain(..splits.length(to_checked.len())).collect();
			let (next, response) = checked.feed(&read).expect("refused a real peer's handshake");
			checked = next;
			to_peer.extend(response);
		}
		if !to_peer.is_empty() {
			let read: Vec<u8> = to_peer.drain(..splits.length(to_peer.len())).collect();
			let stage = peer.take().expect("sent bytes after the handshake");
			match stage.feed(&read).expect("the peer refused our handshake") {
				HandshakeStep::InProgress {
					handshake,
					response_bytes,
				} => {
					to_checked.extend(response_bytes);
					peer = Some(Stage::InProgress(handshake));
				}
				HandshakeStep::Completed {
					response_bytes,
					remaining_bytes,
				} => {
					assert!(remaining_bytes.is_empty(), "sent bytes after the handshake");
					to_checked.extend(response_bytes);
					to_checked.extend_from_slice(tail);
				}
			}
		}
	}
	assert!(peer.is_none(), "the peer never completed");
	assert!(checked.stage.is_none(), "never completed with a real peer");
	assert_eq!(checked.after, tail, "the bytes after the handshake changed");
	true
}

/// A seeded handshake of `peer_type` and the bytes it sends first: a client opens with packets
/// 0 and 1, and a server answers the client's.
fn start(peer_type: PeerType, seed: u64) -> (Stage, Vec<u8>) {
	let handshake = Handshake::with_seed(peer_type, seed);
	match peer_type {
		PeerType::Server => (Stage::Initial(handshake), Vec::new()),
		PeerType::Client => {
			let (handshake, bytes) = handshake.generate_outbound_p0_and_p1();
			(Stage::InProgress(HandshakeInProgress::WaitingForP0(handshake)), bytes)
		}
	}
}

/// The side under test, checked after every read against everything its peer sent so far.
struct Checked {
	/// The handshake, or `None` once it completed.
	stage: Option<Stage>,
	/// The peer's bytes through the read that completed the handshake.
	received: Vec<u8>,
	/// How many bytes this side has sent.
	sent: usize,
	/// The bytes the handshake handed back after itself, and every read since.
	after: Vec<u8>,
}

impl Checked {
	/// The side under test, with the bytes it sends first.
	fn new(peer_type: PeerType) -> (Self, Vec<u8>) {
		let (stage, bytes) = start(peer_type, 0);
		let checked = Self {
			stage: Some(stage),
			received: Vec::new(),
			sent: bytes.len(),
			after: Vec::new(),
		};
		(checked, bytes)
	}

	/// Feed one read and return the response, checking that the handshake refuses only a
	/// foreign version, completes exactly when the peer's three packets have arrived, hands
	/// back every byte after them, and sends each of its own packets once.
	fn feed(mut self, read: &[u8]) -> Result<(Self, Vec<u8>), HandshakeError> {
		let Some(stage) = self.stage.take() else {
			self.after.extend_from_slice(read);
			return Ok((self, Vec::new()));
		};
		let first = self.received.is_empty();
		self.received.extend_from_slice(read);
		let step = match stage.feed(read) {
			Ok(step) => step,
			Err(error) => {
				assert!(
					first && self.received[0] != VERSION,
					"refused a handshake that opened with version {}",
					self.received[0]
				);
				return Err(error);
			}
		};
		assert_eq!(
			self.received[0], VERSION,
			"accepted a handshake that opened with a foreign version"
		);

		let response = match step {
			HandshakeStep::InProgress {
				handshake,
				response_bytes,
			} => {
				assert!(
					self.received.len() < HANDSHAKE_LENGTH,
					"{} bytes did not complete the handshake",
					self.received.len()
				);
				self.stage = Some(Stage::InProgress(handshake));
				response_bytes
			}
			HandshakeStep::Completed {
				response_bytes,
				remaining_bytes,
			} => {
				// The previous read left the handshake in progress, so it held fewer bytes.
				assert!(
					self.received.len() >= HANDSHAKE_LENGTH,
					"completed after {} bytes",
					self.received.len()
				);
				assert_eq!(
					remaining_bytes,
					self.received[HANDSHAKE_LENGTH..],
					"kept or invented bytes past the handshake"
				);
				self.after = remaining_bytes;
				response_bytes
			}
		};
		self.sent += response.len();
		// Packets 0 and 1 go out by the first read, and packet 2 once the peer's packet 1 is in.
		let packet_2 = if self.received.len() > PACKET_LENGTH {
			PACKET_LENGTH
		} else {
			0
		};
		assert_eq!(
			self.sent,
			1 + PACKET_LENGTH + packet_2,
			"sent the wrong bytes after receiving {}",
			self.received.len()
		);
		Ok((self, response))
	}
}

/// Seeded peers of both types, the original handshake's echoing peer, and ffmpeg's side of each
/// captured connection, each fed to the opposite side, plus real peers sending data after their
/// handshakes.
pub(super) fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();
	let mut seed = |mode: u8, split: u8, input: &[u8]| {
		let mut data = vec![mode, split];
		data.extend_from_slice(input);
		seeds.push(Seed {
			target: "rtmp_handshake",
			data,
		});
	};
	let tail = b"after the handshake";

	for (side, peer_type) in [(0, PeerType::Client), (1, PeerType::Server)] {
		let (_, mut bytes) = Handshake::with_seed(peer_type, 1).generate_outbound_p0_and_p1();
		// Packet 2 goes unverified, so any packet completes the handshake.
		bytes.extend_from_slice(&[0; PACKET_LENGTH]);
		bytes.extend_from_slice(tail);
		for split in [0, 4] {
			seed(side, split, &bytes);
		}

		// The original handshake's peer, whose packet 1 carries no digest.
		let mut original = vec![VERSION];
		original.extend_from_slice(&[0; 2 * PACKET_LENGTH]);
		seed(side, 1, &original);
	}
	for (mode, capture) in CAPTURES {
		let side = match mode {
			0 => 0,
			_ => 1,
		};
		seed(side, 4, &capture[..HANDSHAKE_LENGTH + 16]);
	}
	for side in [2, 3] {
		for (peer_seed, split) in [(0, 0), (1, 1), (2, 7)] {
			seed(side | peer_seed << 2, split, tail);
		}
	}
	seeds
}
