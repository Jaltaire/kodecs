/*!
This module provides functionality for handling the RTMP handshake process.  There are two types
of handshakes that can potentially be seen.

The first is the original RTMP handshake that is defined in the official RTMP specification
released by Adobe.  However, if a flash client connects using this handshake then the client
will not play h.264 video (it is assumed this is only a restriction in flash based clients).

Flash player 9 introduced a new handshake that utilizes SHA digests and Diffie-Hellman
encryption key negotiation, and it is required if a connected flash player
is going to display h.264 video.  While there is no official specifications for this format
this module is implemented using a clean-room specification found at
<https://www.cs.cmu.edu/~dst/Adobe/Gallery/RTMPE.txt>.

This handshake module allows for handling both the original and fp9+ handshake methods, and
determines which method of verification to use based on the packet 1 it receives.  The only
time this might fail is if a peer only accepts the originally specified RTMP handshake format
exactly and verifies that bytes 4-7 are zeroes.  At this point in time any (with the prevalence
of h.264 video) all clients and servers should work against the fp9 method so this should not
be an issue.

**Note:** At this point of time we only accept (and send) command bytes of 3, meaning that
no encryption is used.

*/

mod errors;

pub use self::errors::HandshakeError;

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use rind::hmac;
use std::fmt;

const RTMP_PACKET_SIZE: usize = 1536;
/// The only RTMP version we speak: plaintext, with no encryption.
const RTMP_VERSION: u8 = 3;
const SHA256_DIGEST_LENGTH: usize = 32;
const P2_SIG_START_INDEX: usize = RTMP_PACKET_SIZE - SHA256_DIGEST_LENGTH;
const RANDOM_CRUD: [u8; 32] = [
	0xf0, 0xee, 0xc2, 0x4a, 0x80_u8, 0x68_u8, 0xbe_u8, 0xe8_u8, 0x2e_u8, 0x00_u8, 0xd0_u8, 0xd1_u8, 0x02_u8, 0x9e_u8,
	0x7e_u8, 0x57_u8, 0x6e_u8, 0xec_u8, 0x5d_u8, 0x2d_u8, 0x29_u8, 0x80_u8, 0x6f_u8, 0xab_u8, 0x93_u8, 0xb8_u8,
	0xe6_u8, 0x36_u8, 0xcf_u8, 0xeb_u8, 0x31_u8, 0xae_u8,
];
const GENUINE_FMS_CONST: &str = "Genuine Adobe Flash Media Server 001";
const GENUINE_FP_CONST: &str = "Genuine Adobe Flash Player 001";

/// Outcome of advancing an in-progress RTMP [`Handshake`] with incoming bytes.
#[derive(Debug)]
pub enum HandshakeStep {
	/// The handshake is still waiting for more peer bytes.
	InProgress {
		/// The handshake in its current typed stage.
		handshake: HandshakeInProgress,

		/// Any bytes that should be sent to the peer as a response.
		response_bytes: Vec<u8>,
	},

	/// The handshake has concluded; the `Handshake` has been consumed and cannot be driven again.
	Completed {
		/// Any bytes that should be sent to the peer as a response.
		response_bytes: Vec<u8>,

		/// Any bytes left over after completing the handshake.
		remaining_bytes: Vec<u8>,
	},
}

/// The type of peer being represented by the handshake.
///
/// This only matters due to the FP9 handshaking process, where the client and server use different
/// calculations for packet generation.
#[derive(Debug, Eq, PartialEq, Clone, Copy)]
pub enum PeerType {
	/// Handshake being represented as a server
	Server,

	/// Handshake being represented as a client
	Client,
}

mod sealed {
	#[expect(
		unnameable_types,
		reason = "sealed typestate trait prevents downstream implementations"
	)]
	pub trait Sealed {}
}

/// Marker trait for the stage of an RTMP [`Handshake`].
///
/// The handshake advances strictly forward:
/// - [`Initial`] -> [`WaitingForP0`] -> [`WaitingForP1`] -> [`WaitingForP2`] -> [`HandshakeStep::Completed`].
pub trait HandshakeState: sealed::Sealed {}

/// Initial stage before outbound packets 0 and 1 have been emitted.
#[derive(Debug)]
pub struct Initial;
impl sealed::Sealed for Initial {}
impl HandshakeState for Initial {}

/// Outbound packets 0 and 1 have been emitted; waiting for the peer's 1-byte version (P0).
#[derive(Debug)]
pub struct WaitingForP0;
impl sealed::Sealed for WaitingForP0 {}
impl HandshakeState for WaitingForP0 {}

/// Received P0; buffering bytes until the peer's 1536-byte P1 arrives.
#[derive(Debug)]
pub struct WaitingForP1 {
	input_buffer: Vec<u8>,
}
impl sealed::Sealed for WaitingForP1 {}
impl HandshakeState for WaitingForP1 {}

/// Received P1 and emitted P2; buffering bytes until the peer's 1536-byte P2 arrives.
#[derive(Debug)]
pub struct WaitingForP2 {
	input_buffer: Vec<u8>,
}
impl sealed::Sealed for WaitingForP2 {}
impl HandshakeState for WaitingForP2 {}

/// An active RTMP handshake in one of its post-initiation waiting stages.
#[derive(Debug)]
pub enum HandshakeInProgress {
	/// Waiting for the peer's version byte.
	WaitingForP0(Handshake<WaitingForP0>),
	/// Waiting for the peer's P1.
	WaitingForP1(Handshake<WaitingForP1>),
	/// Waiting for the peer's P2.
	WaitingForP2(Handshake<WaitingForP2>),
}

impl HandshakeInProgress {
	/// Feed incoming bytes into whichever stage the handshake is currently in.
	pub fn process_bytes(self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		match self {
			Self::WaitingForP0(h) => h.process_bytes(data),
			Self::WaitingForP1(h) => h.process_bytes(data),
			Self::WaitingForP2(h) => h.process_bytes(data),
		}
	}

	/// Panics if the handshake holds a whole packet it should have consumed.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		match self {
			Self::WaitingForP0(_) => {}
			Self::WaitingForP1(h) => h.assert_bounded(),
			Self::WaitingForP2(h) => h.assert_bounded(),
		}
	}
}

/// Struct that handles the handshaking process in stage `S`.
///
/// It should be noted that the current system does not perform validation on the peer's p2 packet.
/// This is due to the complicated hmac verification.  While this verification was successful when
/// tested agains OBS, Ffmpeg, Mplayer, and Evostream, but for some reason Flash clients would fail
/// the hmac verification.
///
/// Due to the documentation on the fp9 handshake being third party, the hmac verification was
/// removed.  It is now assumed that as long as the peer sent us a p2 packet, and they did not
/// dicsonnect us after receiving our p2 packet, that the handshake was successful.  This has
/// allowed us to succeed in handshaking with flash players, and there are still enough checks that
/// it should be unlikely for too many false positives.
///
/// ## Examples
///
/// ```
/// use kodecs_rtmp::handshake::{Handshake, HandshakeStep, PeerType};
///
/// let client = Handshake::new(PeerType::Client);
/// let server = Handshake::new(PeerType::Server);
///
/// let (client, c0_and_c1) = client.generate_outbound_p0_and_p1();
/// let (server, s0_s1_and_s2) = match server.process_bytes(&c0_and_c1[..]) {
///     Ok(HandshakeStep::InProgress { handshake, response_bytes }) => (handshake, response_bytes),
///     x => panic!("Unexpected process_bytes response: {:?}", x),
/// };
///
/// let c2 = match client.process_bytes(&s0_s1_and_s2[..]) {
///     Ok(HandshakeStep::Completed { response_bytes, .. }) => response_bytes,
///     x => panic!("Unexpected s0_s1_and_s2 process_bytes response: {:?}", x),
/// };
///
/// match server.process_bytes(&c2[..]) {
///     Ok(HandshakeStep::Completed { .. }) => {},
///     x => panic!("Unexpected process_bytes response: {:?}", x),
/// }
/// ```
///
pub struct Handshake<S: HandshakeState = Initial> {
	peer_type: PeerType,
	/// Fills the random bytes of our packets 1 and 2. Boxed so the generator's state does not
	/// inflate every stage the handshake moves through.
	rng: Box<StdRng>,
	state: S,
}

impl<S: HandshakeState + fmt::Debug> fmt::Debug for Handshake<S> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// The generator's state would let a reader predict our packets.
		f.debug_struct("Handshake")
			.field("peer_type", &self.peer_type)
			.field("state", &self.state)
			.finish_non_exhaustive()
	}
}

impl<S: HandshakeState> Handshake<S> {
	fn transition<N: HandshakeState>(self, state: N) -> Handshake<N> {
		Handshake {
			peer_type: self.peer_type,
			rng: self.rng,
			state,
		}
	}
}

impl Handshake<Initial> {
	/// Creates a new handshake handling instance in the [`Initial`] stage.
	///
	/// The Flash Player 9 handshake requires generating a different packet 1 depending if you
	/// are the client or the server, and thus this must be specified when creating a new
	/// `Handshake` instance.
	pub fn new(peer_type: PeerType) -> Self {
		Self::from_rng(peer_type, Box::new(rand::make_rng()))
	}

	/// Creates a handshake whose random packet bytes derive from `seed`, so a test, fuzz
	/// target, or simulation replays the same packets. [`Handshake::new`] seeds from the OS.
	pub fn with_seed(peer_type: PeerType, seed: u64) -> Self {
		Self::from_rng(peer_type, Box::new(StdRng::seed_from_u64(seed)))
	}

	fn from_rng(peer_type: PeerType, rng: Box<StdRng>) -> Self {
		Self {
			peer_type,
			rng,
			state: Initial,
		}
	}

	/// Creates packets 0 and 1 to send to the peer and advances to [`WaitingForP0`].
	///
	/// This is required for clients to initiate the handshake; servers may also call
	/// [`process_bytes`](Self::process_bytes) directly, which emits packets 0 and 1 in the
	/// response before parsing the peer's bytes.
	///
	/// For now this only sends a command byte of 3 (no encryption).
	pub fn generate_outbound_p0_and_p1(mut self) -> (Handshake<WaitingForP0>, Vec<u8>) {
		const ADOBE_VERSION: [u8; 4] = [128_u8, 0_u8, 7_u8, 2_u8]; // Copied from jw player handshake

		// Leave time field as zero, version field as ADOBE_VERSION, and fill the rest with
		// random data, part of which selects the digest offset.
		let mut p1 = [0_u8; RTMP_PACKET_SIZE];
		self.rng.fill_bytes(&mut p1[8..]);
		p1[4..8].copy_from_slice(&ADOBE_VERSION);

		let (digest_offset, constant_key) = match self.peer_type {
			PeerType::Server => (get_server_digest_offset(&p1), GENUINE_FMS_CONST),
			PeerType::Client => (get_client_digest_offset(&p1), GENUINE_FP_CONST),
		};

		let digest_offset = digest_offset as usize;
		let digest = calc_hmac_from_parts(
			&p1[..digest_offset],
			&p1[digest_offset + SHA256_DIGEST_LENGTH..],
			constant_key.as_bytes(),
		);
		p1[digest_offset..digest_offset + SHA256_DIGEST_LENGTH].copy_from_slice(&digest);

		let mut output = Vec::with_capacity(1 + RTMP_PACKET_SIZE);
		output.push(RTMP_VERSION);
		output.extend_from_slice(&p1);

		(self.transition(WaitingForP0), output)
	}

	/// Emits outbound packets 0 and 1 and then processes `data`.
	pub fn process_bytes(self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		// Refuse a foreign version before spending randomness and HMACs on a reply.
		if data.first().is_some_and(|&version| version != RTMP_VERSION) {
			return Err(HandshakeError::BadVersionId);
		}
		let (next, mut response_bytes) = self.generate_outbound_p0_and_p1();
		match next.process_bytes(data)? {
			HandshakeStep::InProgress {
				handshake,
				response_bytes: more,
			} => {
				response_bytes.extend(more);
				Ok(HandshakeStep::InProgress {
					handshake,
					response_bytes,
				})
			}
			HandshakeStep::Completed {
				response_bytes: more,
				remaining_bytes,
			} => {
				response_bytes.extend(more);
				Ok(HandshakeStep::Completed {
					response_bytes,
					remaining_bytes,
				})
			}
		}
	}
}

impl Handshake<WaitingForP0> {
	/// Processes incoming bytes starting with the peer's P0 version byte.
	pub fn process_bytes(self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		let Some((&version, rest)) = data.split_first() else {
			return Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP0(self),
				response_bytes: Vec::new(),
			});
		};

		if version != RTMP_VERSION {
			return Err(HandshakeError::BadVersionId);
		}

		let next = self.transition(WaitingForP1 {
			input_buffer: Vec::with_capacity(RTMP_PACKET_SIZE),
		});
		next.process_bytes(rest)
	}
}

impl Handshake<WaitingForP1> {
	/// Processes incoming bytes until P1 is complete, then continues into [`WaitingForP2`].
	pub fn process_bytes(mut self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		self.state.input_buffer.extend_from_slice(data);
		if self.state.input_buffer.len() < RTMP_PACKET_SIZE {
			return Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP1(self),
				response_bytes: Vec::new(),
			});
		}

		let mut received_packet_1 = [0_u8; RTMP_PACKET_SIZE];
		received_packet_1.copy_from_slice(&self.state.input_buffer[..RTMP_PACKET_SIZE]);
		self.state.input_buffer.drain(..RTMP_PACKET_SIZE);

		let p1_key = match self.peer_type {
			PeerType::Server => GENUINE_FP_CONST.as_bytes(),
			PeerType::Client => GENUINE_FMS_CONST.as_bytes(),
		};

		let p2_response = match get_digest_for_received_packet(&received_packet_1, p1_key) {
			None => {
				// No FP9 digest: treat as original RTMP handshake (echo p1 back). Some peers
				// like YouTube send a non-zero version while still expecting an original handshake.
				received_packet_1.to_vec()
			}
			Some(received_digest) => {
				let mut output_packet = [0_u8; RTMP_PACKET_SIZE];
				self.rng.fill_bytes(&mut output_packet);

				let p2_const = match self.peer_type {
					PeerType::Server => GENUINE_FMS_CONST.as_bytes(),
					PeerType::Client => GENUINE_FP_CONST.as_bytes(),
				};
				let mut p2_key = Vec::with_capacity(p2_const.len() + RANDOM_CRUD.len());
				p2_key.extend_from_slice(p2_const);
				p2_key.extend_from_slice(&RANDOM_CRUD);

				let hmac1 = calc_hmac(&received_digest, &p2_key);
				let hmac2 = calc_hmac(&output_packet[..P2_SIG_START_INDEX], &hmac1);

				// the hmac2 signature is written to the end of the p2 packet
				output_packet[P2_SIG_START_INDEX..P2_SIG_START_INDEX + SHA256_DIGEST_LENGTH]
					.copy_from_slice(&hmac2[..SHA256_DIGEST_LENGTH]);
				output_packet.to_vec()
			}
		};

		let input_buffer = std::mem::take(&mut self.state.input_buffer);
		let next = self.transition(WaitingForP2 { input_buffer });
		match next.process_bytes(&[])? {
			HandshakeStep::InProgress {
				handshake,
				response_bytes: _,
			} => Ok(HandshakeStep::InProgress {
				handshake,
				response_bytes: p2_response,
			}),
			HandshakeStep::Completed {
				response_bytes: _,
				remaining_bytes,
			} => Ok(HandshakeStep::Completed {
				response_bytes: p2_response,
				remaining_bytes,
			}),
		}
	}

	/// Panics if the handshake holds a whole P1 it should have consumed.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.state.input_buffer.len() < RTMP_PACKET_SIZE,
			"{} handshake bytes buffered",
			self.state.input_buffer.len()
		);
	}
}

impl Handshake<WaitingForP2> {
	/// Processes incoming bytes until P2 is complete, consuming the handshake.
	pub fn process_bytes(mut self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		self.state.input_buffer.extend_from_slice(data);
		if self.state.input_buffer.len() < RTMP_PACKET_SIZE {
			return Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP2(self),
				response_bytes: Vec::new(),
			});
		}

		// Packet 2's signature goes unverified: Flash players fail that check though VLC,
		// ffmpeg, and others pass it (see `Handshake`'s docs).
		self.state.input_buffer.drain(..RTMP_PACKET_SIZE);
		Ok(HandshakeStep::Completed {
			response_bytes: Vec::new(),
			remaining_bytes: self.state.input_buffer,
		})
	}

	/// Panics if the handshake holds a whole P2 it should have consumed.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.state.input_buffer.len() < RTMP_PACKET_SIZE,
			"{} handshake bytes buffered",
			self.state.input_buffer.len()
		);
	}
}

fn get_digest_for_received_packet(packet: &[u8; RTMP_PACKET_SIZE], key: &[u8]) -> Option<[u8; SHA256_DIGEST_LENGTH]> {
	// Peers may place the digest pointer at index 8 or 772; try both.
	for offset in [get_client_digest_offset(packet), get_server_digest_offset(packet)] {
		let offset = offset as usize;
		let (before, rest) = packet.split_at(offset);
		let (digest, after) = rest.split_at(SHA256_DIGEST_LENGTH);
		if calc_hmac_from_parts(before, after, key) == digest {
			return Some(digest.try_into().unwrap());
		}
	}
	None
}

fn get_server_digest_offset(data: &[u8; RTMP_PACKET_SIZE]) -> u32 {
	let first_four_byte_sum = (data[772] as u32) + (data[773] as u32) + (data[774] as u32) + (data[775] as u32);

	(first_four_byte_sum % 728) + 776
}

fn get_client_digest_offset(data: &[u8; RTMP_PACKET_SIZE]) -> u32 {
	let first_four_byte_sum = (data[8] as u32) + (data[9] as u32) + (data[10] as u32) + (data[11] as u32);

	(first_four_byte_sum % 728) + 12
}

fn calc_hmac_from_parts(part1: &[u8], part2: &[u8], key: &[u8]) -> [u8; SHA256_DIGEST_LENGTH] {
	let key = hmac::Key::new(&hmac::HMAC_SHA256, key);
	let mut mac = hmac::Context::with_key(&key);
	mac.update(part1);
	mac.update(part2);
	mac.sign().as_ref().try_into().unwrap()
}

fn calc_hmac(input: &[u8], key: &[u8]) -> [u8; SHA256_DIGEST_LENGTH] {
	let key = hmac::Key::new(&hmac::HMAC_SHA256, key);
	hmac::sign(&key, input).as_ref().try_into().unwrap()
}

#[cfg(test)]
mod tests {
	use super::*;

	// Since the handshake requires SHA digest computations, the easiest way to test this
	// is to take network traffic via JWPlayer's flash player and validate directly against that
	const JWPLAYER_C0: [u8; 1] = [3_u8];
	const JWPLAYER_C1: [u8; 1536] = [
		0x00_u8, 0x12_u8, 0x6c_u8, 0xbb_u8, 0x80_u8, 0x00_u8, 0x07_u8, 0x02_u8, 0x62_u8, 0x3f_u8, 0x16_u8, 0x27_u8,
		0xc6_u8, 0x1d_u8, 0xac_u8, 0x34_u8, 0x38_u8, 0x46_u8, 0xf2_u8, 0xbc_u8, 0x67_u8, 0xce_u8, 0xed_u8, 0xac_u8,
		0xe3_u8, 0x00_u8, 0x0d_u8, 0x73_u8, 0x54_u8, 0x46_u8, 0x03_u8, 0x95_u8, 0xba_u8, 0xc3_u8, 0x3b_u8, 0xd7_u8,
		0xf5_u8, 0xa4_u8, 0x40_u8, 0x5f_u8, 0xa9_u8, 0xd4_u8, 0x7b_u8, 0x0d_u8, 0x91_u8, 0xd9_u8, 0x98_u8, 0xbd_u8,
		0xaf_u8, 0x21_u8, 0xd0_u8, 0x3d_u8, 0xd4_u8, 0xf0_u8, 0x2f_u8, 0x91_u8, 0x47_u8, 0xd3_u8, 0xd4_u8, 0x70_u8,
		0x5b_u8, 0xd4_u8, 0xd0_u8, 0x67_u8, 0x84_u8, 0x64_u8, 0x2b_u8, 0x0d_u8, 0x29_u8, 0x66_u8, 0xbd_u8, 0x02_u8,
		0x09_u8, 0x86_u8, 0x8b_u8, 0x64_u8, 0x0d_u8, 0x45_u8, 0x01_u8, 0xb0_u8, 0xf8_u8, 0xa7_u8, 0xca_u8, 0x0e_u8,
		0xa2_u8, 0x47_u8, 0x6d_u8, 0x2a_u8, 0xec_u8, 0x94_u8, 0xc0_u8, 0xc8_u8, 0x75_u8, 0x1f_u8, 0x44_u8, 0x64_u8,
		0xb5_u8, 0xa9_u8, 0x18_u8, 0x3c_u8, 0x81_u8, 0xcb_u8, 0x86_u8, 0xc0_u8, 0x6d_u8, 0xe6_u8, 0x93_u8, 0x9d_u8,
		0x86_u8, 0x5c_u8, 0x96_u8, 0x43_u8, 0xc7_u8, 0xac_u8, 0x53_u8, 0xf7_u8, 0xb8_u8, 0xf8_u8, 0xbb_u8, 0x5d_u8,
		0x73_u8, 0xa7_u8, 0x5a_u8, 0x3a_u8, 0x78_u8, 0xf2_u8, 0xaa_u8, 0x88_u8, 0x21_u8, 0x2d_u8, 0x78_u8, 0x0f_u8,
		0x86_u8, 0xc0_u8, 0xcb_u8, 0x61_u8, 0x0d_u8, 0x03_u8, 0xcf_u8, 0x54_u8, 0x81_u8, 0xc7_u8, 0xab_u8, 0xd3_u8,
		0x76_u8, 0xb6_u8, 0x13_u8, 0x38_u8, 0x03_u8, 0xcf_u8, 0x53_u8, 0x96_u8, 0x41_u8, 0xa3_u8, 0xc9_u8, 0xbc_u8,
		0x8b_u8, 0x48_u8, 0x2a_u8, 0x58_u8, 0xc9_u8, 0xd3_u8, 0xf3_u8, 0x65_u8, 0x96_u8, 0x96_u8, 0x0f_u8, 0x1c_u8,
		0x8a_u8, 0x88_u8, 0xb3_u8, 0x7c_u8, 0xbb_u8, 0x53_u8, 0x40_u8, 0x53_u8, 0x47_u8, 0xa2_u8, 0xf8_u8, 0xbe_u8,
		0x57_u8, 0xe1_u8, 0x8a_u8, 0x3b_u8, 0xc1_u8, 0xf6_u8, 0xdc_u8, 0x97_u8, 0x32_u8, 0xfb_u8, 0xeb_u8, 0x4b_u8,
		0x06_u8, 0x8e_u8, 0x70_u8, 0x68_u8, 0x71_u8, 0x84_u8, 0x71_u8, 0xdc_u8, 0x6e_u8, 0xae_u8, 0x54_u8, 0xa5_u8,
		0xa7_u8, 0xb7_u8, 0x18_u8, 0xf8_u8, 0xdf_u8, 0x89_u8, 0xab_u8, 0x1f_u8, 0x04_u8, 0x64_u8, 0xa3_u8, 0xc1_u8,
		0x40_u8, 0x82_u8, 0xab_u8, 0x8d_u8, 0x7f_u8, 0x41_u8, 0xac_u8, 0xdd_u8, 0xc5_u8, 0x2c_u8, 0xe1_u8, 0xe5_u8,
		0x45_u8, 0x6f_u8, 0x00_u8, 0x72_u8, 0xdf_u8, 0x49_u8, 0xe8_u8, 0x7a_u8, 0x09_u8, 0x34_u8, 0xa3_u8, 0xce_u8,
		0xb9_u8, 0x06_u8, 0xd4_u8, 0x09_u8, 0x45_u8, 0x48_u8, 0x07_u8, 0x9b_u8, 0x82_u8, 0x9a_u8, 0xab_u8, 0xff_u8,
		0xf8_u8, 0x86_u8, 0x97_u8, 0xc3_u8, 0x90_u8, 0xd1_u8, 0x1d_u8, 0x24_u8, 0xe9_u8, 0x81_u8, 0x3b_u8, 0x22_u8,
		0x5f_u8, 0xb1_u8, 0x01_u8, 0x47_u8, 0xb7_u8, 0xb0_u8, 0xa4_u8, 0xc7_u8, 0x79_u8, 0x4c_u8, 0xf7_u8, 0xae_u8,
		0x09_u8, 0xdc_u8, 0x34_u8, 0xe9_u8, 0x25_u8, 0x2c_u8, 0x7c_u8, 0x46_u8, 0x7b_u8, 0x1b_u8, 0x02_u8, 0x7c_u8,
		0x07_u8, 0x2a_u8, 0xa2_u8, 0x6c_u8, 0xce_u8, 0xcc_u8, 0x01_u8, 0xfe_u8, 0xa2_u8, 0x02_u8, 0xbb_u8, 0xc1_u8,
		0x5d_u8, 0x41_u8, 0x21_u8, 0xea_u8, 0xd7_u8, 0x95_u8, 0x9e_u8, 0x26_u8, 0xfe_u8, 0x8d_u8, 0xdb_u8, 0xe8_u8,
		0x33_u8, 0x9a_u8, 0xf9_u8, 0x0e_u8, 0x1b_u8, 0x00_u8, 0xa7_u8, 0x28_u8, 0x84_u8, 0x52_u8, 0xd8_u8, 0x30_u8,
		0xb5_u8, 0x05_u8, 0xba_u8, 0x87_u8, 0xa9_u8, 0x23_u8, 0xe3_u8, 0x46_u8, 0xa5_u8, 0x78_u8, 0x10_u8, 0x7a_u8,
		0xe5_u8, 0xa9_u8, 0xcc_u8, 0xf1_u8, 0xa5_u8, 0xae_u8, 0x95_u8, 0xe8_u8, 0xd0_u8, 0xe4_u8, 0xc3_u8, 0x43_u8,
		0xc4_u8, 0x45_u8, 0x9c_u8, 0x4e_u8, 0xcd_u8, 0xa3_u8, 0x8c_u8, 0x52_u8, 0xc8_u8, 0x94_u8, 0x6c_u8, 0x86_u8,
		0xab_u8, 0x77_u8, 0xa4_u8, 0xde_u8, 0x39_u8, 0x0f_u8, 0x7b_u8, 0x98_u8, 0x0b_u8, 0xd3_u8, 0x94_u8, 0xe4_u8,
		0x21_u8, 0x40_u8, 0xb5_u8, 0x0d_u8, 0xc1_u8, 0x01_u8, 0x94_u8, 0x83_u8, 0xa4_u8, 0xc8_u8, 0xf2_u8, 0x27_u8,
		0xda_u8, 0x7f_u8, 0x3f_u8, 0x8a_u8, 0xce_u8, 0xfa_u8, 0x1d_u8, 0x2c_u8, 0xa2_u8, 0x39_u8, 0xa0_u8, 0x8a_u8,
		0x73_u8, 0x87_u8, 0x87_u8, 0x9f_u8, 0x9f_u8, 0xc8_u8, 0xa2_u8, 0xa4_u8, 0x0a_u8, 0x07_u8, 0x88_u8, 0x0d_u8,
		0x98_u8, 0x8e_u8, 0xd5_u8, 0xcb_u8, 0x1b_u8, 0x2b_u8, 0x00_u8, 0x7a_u8, 0xbb_u8, 0xaf_u8, 0xce_u8, 0x8a_u8,
		0x54_u8, 0x52_u8, 0x35_u8, 0x37_u8, 0x64_u8, 0xc3_u8, 0x6c_u8, 0xbc_u8, 0x07_u8, 0xe5_u8, 0x70_u8, 0x13_u8,
		0x1b_u8, 0x24_u8, 0xa6_u8, 0x9c_u8, 0x48_u8, 0xc4_u8, 0xa4_u8, 0x3f_u8, 0x38_u8, 0xd6_u8, 0x22_u8, 0x98_u8,
		0x89_u8, 0x9c_u8, 0x38_u8, 0x03_u8, 0xdc_u8, 0x1e_u8, 0x44_u8, 0xcf_u8, 0xe9_u8, 0x6c_u8, 0x5e_u8, 0x48_u8,
		0x9a_u8, 0x33_u8, 0xc4_u8, 0x9f_u8, 0xb9_u8, 0xc0_u8, 0xbe_u8, 0x79_u8, 0x6d_u8, 0x4c_u8, 0x9e_u8, 0x82_u8,
		0xab_u8, 0x61_u8, 0x6a_u8, 0xd3_u8, 0x95_u8, 0x1d_u8, 0x56_u8, 0xd2_u8, 0x12_u8, 0xbc_u8, 0x3b_u8, 0x15_u8,
		0x9c_u8, 0x1e_u8, 0x95_u8, 0x0a_u8, 0x36_u8, 0x2c_u8, 0x1e_u8, 0xfd_u8, 0xcb_u8, 0x73_u8, 0x46_u8, 0x4e_u8,
		0x4c_u8, 0xe5_u8, 0x53_u8, 0x63_u8, 0xae_u8, 0xf1_u8, 0x96_u8, 0xe4_u8, 0x76_u8, 0x75_u8, 0x28_u8, 0x36_u8,
		0x94_u8, 0xc9_u8, 0xb6_u8, 0x35_u8, 0xb7_u8, 0x5a_u8, 0x32_u8, 0xfa_u8, 0xd1_u8, 0x7c_u8, 0xe5_u8, 0x80_u8,
		0x0b_u8, 0x33_u8, 0x0c_u8, 0xaa_u8, 0x35_u8, 0xbf_u8, 0x96_u8, 0xc0_u8, 0xe5_u8, 0x02_u8, 0x55_u8, 0x80_u8,
		0x97_u8, 0x68_u8, 0x6d_u8, 0xf5_u8, 0x52_u8, 0xb3_u8, 0x4b_u8, 0x77_u8, 0x0c_u8, 0x1b_u8, 0x8a_u8, 0x55_u8,
		0xcd_u8, 0xa0_u8, 0x88_u8, 0x84_u8, 0xce_u8, 0x02_u8, 0x6c_u8, 0x99_u8, 0x76_u8, 0x91_u8, 0x7a_u8, 0x61_u8,
		0x79_u8, 0x3a_u8, 0xc1_u8, 0x66_u8, 0xcd_u8, 0xe9_u8, 0x36_u8, 0x73_u8, 0x2d_u8, 0x41_u8, 0xd2_u8, 0x2b_u8,
		0x05_u8, 0xc4_u8, 0x88_u8, 0x11_u8, 0x74_u8, 0x24_u8, 0x83_u8, 0x50_u8, 0xed_u8, 0x37_u8, 0x5e_u8, 0xc5_u8,
		0xc3_u8, 0xfa_u8, 0x84_u8, 0x4d_u8, 0x81_u8, 0xf3_u8, 0x2d_u8, 0xf7_u8, 0xf0_u8, 0xfd_u8, 0x08_u8, 0xbc_u8,
		0x10_u8, 0x9e_u8, 0xe2_u8, 0xef_u8, 0xdb_u8, 0x4f_u8, 0xcb_u8, 0x6e_u8, 0x9e_u8, 0x14_u8, 0x28_u8, 0x39_u8,
		0x3a_u8, 0x9a_u8, 0xfa_u8, 0x49_u8, 0xf8_u8, 0x63_u8, 0x63_u8, 0x8e_u8, 0xa7_u8, 0xe1_u8, 0xb6_u8, 0xdf_u8,
		0x37_u8, 0xbd_u8, 0xd7_u8, 0xa6_u8, 0xfd_u8, 0xcf_u8, 0x40_u8, 0x40_u8, 0x3d_u8, 0x00_u8, 0xb8_u8, 0x5b_u8,
		0x44_u8, 0x40_u8, 0x82_u8, 0x3e_u8, 0x49_u8, 0x9d_u8, 0xcb_u8, 0xf5_u8, 0xaa_u8, 0x30_u8, 0x08_u8, 0x04_u8,
		0x95_u8, 0x39_u8, 0x87_u8, 0xb9_u8, 0x1f_u8, 0xb3_u8, 0xb7_u8, 0xfc_u8, 0xe4_u8, 0x72_u8, 0x1e_u8, 0xbc_u8,
		0x82_u8, 0x7b_u8, 0x16_u8, 0x7f_u8, 0x2c_u8, 0xea_u8, 0x06_u8, 0x9e_u8, 0x5c_u8, 0xb1_u8, 0xb7_u8, 0x34_u8,
		0x46_u8, 0x62_u8, 0x11_u8, 0xf6_u8, 0x1e_u8, 0x4a_u8, 0xcd_u8, 0xeb_u8, 0xa8_u8, 0xed_u8, 0x1a_u8, 0xb6_u8,
		0x51_u8, 0xc3_u8, 0x68_u8, 0xfb_u8, 0x31_u8, 0x2d_u8, 0x9d_u8, 0x84_u8, 0x21_u8, 0x9e_u8, 0x96_u8, 0xbf_u8,
		0xe5_u8, 0x1b_u8, 0x6b_u8, 0x7b_u8, 0x83_u8, 0x47_u8, 0xdd_u8, 0x45_u8, 0xff_u8, 0xc2_u8, 0x70_u8, 0x5d_u8,
		0xc3_u8, 0xa5_u8, 0x1d_u8, 0x6b_u8, 0x79_u8, 0x27_u8, 0xd1_u8, 0x6d_u8, 0x45_u8, 0x47_u8, 0x7b_u8, 0x25_u8,
		0xaf_u8, 0xed_u8, 0x58_u8, 0x1d_u8, 0x8f_u8, 0x2d_u8, 0xcd_u8, 0xeb_u8, 0x25_u8, 0x5e_u8, 0x62_u8, 0x68_u8,
		0x5f_u8, 0x33_u8, 0xf3_u8, 0x50_u8, 0x81_u8, 0x0f_u8, 0x5f_u8, 0x95_u8, 0x85_u8, 0xf9_u8, 0x99_u8, 0x05_u8,
		0x1d_u8, 0xff_u8, 0x6c_u8, 0x9a_u8, 0x9e_u8, 0x3d_u8, 0x3d_u8, 0xd1_u8, 0x1f_u8, 0x53_u8, 0x3a_u8, 0x2e_u8,
		0x26_u8, 0x2e_u8, 0x6b_u8, 0xda_u8, 0xb5_u8, 0x41_u8, 0x6d_u8, 0x36_u8, 0x45_u8, 0x57_u8, 0x1f_u8, 0x0f_u8,
		0xea_u8, 0x24_u8, 0x3e_u8, 0xce_u8, 0x54_u8, 0x79_u8, 0x25_u8, 0x8a_u8, 0x9c_u8, 0x27_u8, 0xe8_u8, 0x72_u8,
		0x27_u8, 0x74_u8, 0x4e_u8, 0x05_u8, 0x71_u8, 0x01_u8, 0x9f_u8, 0x68_u8, 0xdf_u8, 0x44_u8, 0xc7_u8, 0x25_u8,
		0xc8_u8, 0xbc_u8, 0x95_u8, 0x7f_u8, 0x33_u8, 0xea_u8, 0x08_u8, 0xa9_u8, 0xc4_u8, 0x40_u8, 0x15_u8, 0x93_u8,
		0xac_u8, 0x69_u8, 0x04_u8, 0x8e_u8, 0xd9_u8, 0xb1_u8, 0x98_u8, 0x18_u8, 0xff_u8, 0x16_u8, 0x33_u8, 0x61_u8,
		0x18_u8, 0xb3_u8, 0x08_u8, 0xd0_u8, 0x84_u8, 0x8c_u8, 0x49_u8, 0xdc_u8, 0x22_u8, 0x2b_u8, 0x9c_u8, 0x09_u8,
		0xc5_u8, 0x56_u8, 0x97_u8, 0xed_u8, 0x80_u8, 0xeb_u8, 0x03_u8, 0xba_u8, 0x66_u8, 0x33_u8, 0xdc_u8, 0xf9_u8,
		0x7a_u8, 0xea_u8, 0xff_u8, 0xc6_u8, 0x27_u8, 0xef_u8, 0xd6_u8, 0x02_u8, 0x4e_u8, 0x1b_u8, 0xa7_u8, 0x2d_u8,
		0xfb_u8, 0x58_u8, 0xd7_u8, 0xe8_u8, 0x55_u8, 0x48_u8, 0x4b_u8, 0x85_u8, 0xb2_u8, 0x0c_u8, 0xea_u8, 0xac_u8,
		0x66_u8, 0x59_u8, 0x12_u8, 0x0e_u8, 0xcc_u8, 0x08_u8, 0xb9_u8, 0x1e_u8, 0x08_u8, 0xdb_u8, 0x7b_u8, 0x01_u8,
		0x60_u8, 0x70_u8, 0xb7_u8, 0xd2_u8, 0x49_u8, 0x62_u8, 0x5b_u8, 0x4e_u8, 0x45_u8, 0x9e_u8, 0xf4_u8, 0xf4_u8,
		0x9c_u8, 0x73_u8, 0xbd_u8, 0x20_u8, 0xaf_u8, 0xaf_u8, 0xc2_u8, 0xb9_u8, 0xcb_u8, 0x37_u8, 0x10_u8, 0x92_u8,
		0xed_u8, 0x8a_u8, 0x62_u8, 0x11_u8, 0x64_u8, 0x66_u8, 0xf4_u8, 0xe2_u8, 0x59_u8, 0x7e_u8, 0xaa_u8, 0x24_u8,
		0x76_u8, 0x64_u8, 0x18_u8, 0xab_u8, 0x34_u8, 0x6d_u8, 0x18_u8, 0xc8_u8, 0xc9_u8, 0x1f_u8, 0xba_u8, 0x62_u8,
		0x03_u8, 0x01_u8, 0xa9_u8, 0xfb_u8, 0xe3_u8, 0xe5_u8, 0x15_u8, 0x06_u8, 0x9d_u8, 0xb0_u8, 0x8f_u8, 0x49_u8,
		0xa3_u8, 0x4f_u8, 0x91_u8, 0x44_u8, 0x3a_u8, 0xd5_u8, 0x25_u8, 0xd0_u8, 0x55_u8, 0x52_u8, 0x0f_u8, 0x6b_u8,
		0x19_u8, 0x30_u8, 0xfb_u8, 0x9b_u8, 0x2a_u8, 0x47_u8, 0xef_u8, 0xbb_u8, 0xdd_u8, 0x36_u8, 0x36_u8, 0xad_u8,
		0x66_u8, 0x91_u8, 0x6f_u8, 0x88_u8, 0xe9_u8, 0xd2_u8, 0xb4_u8, 0x2d_u8, 0xcd_u8, 0x99_u8, 0xd2_u8, 0xb7_u8,
		0x0a_u8, 0xec_u8, 0xa1_u8, 0x6c_u8, 0xba_u8, 0xdb_u8, 0xf8_u8, 0x6a_u8, 0xd7_u8, 0xed_u8, 0x82_u8, 0xd3_u8,
		0x72_u8, 0x94_u8, 0x4c_u8, 0x57_u8, 0x5f_u8, 0x9a_u8, 0xaa_u8, 0xb4_u8, 0x04_u8, 0x92_u8, 0x52_u8, 0x36_u8,
		0xca_u8, 0x11_u8, 0xef_u8, 0x81_u8, 0x7a_u8, 0x83_u8, 0xa8_u8, 0x87_u8, 0x24_u8, 0x6d_u8, 0xe2_u8, 0x10_u8,
		0x43_u8, 0xd4_u8, 0xe2_u8, 0x9e_u8, 0x25_u8, 0x37_u8, 0x83_u8, 0xdc_u8, 0x72_u8, 0x7f_u8, 0x63_u8, 0x19_u8,
		0xf8_u8, 0x2a_u8, 0x84_u8, 0x94_u8, 0x6c_u8, 0xf2_u8, 0xf6_u8, 0xaf_u8, 0x4a_u8, 0x53_u8, 0x28_u8, 0xd8_u8,
		0xb8_u8, 0x5e_u8, 0xd0_u8, 0x1e_u8, 0x45_u8, 0x65_u8, 0x43_u8, 0xbd_u8, 0x72_u8, 0x4b_u8, 0x55_u8, 0x0a_u8,
		0x00_u8, 0xac_u8, 0x39_u8, 0x42_u8, 0xdc_u8, 0xef_u8, 0x9b_u8, 0x25_u8, 0x4e_u8, 0x36_u8, 0x61_u8, 0x2f_u8,
		0x0d_u8, 0xdb_u8, 0x80_u8, 0x0f_u8, 0x8f_u8, 0xe6_u8, 0x1e_u8, 0x0e_u8, 0xd2_u8, 0x7e_u8, 0x12_u8, 0x28_u8,
		0x56_u8, 0xf5_u8, 0x33_u8, 0x8c_u8, 0xa8_u8, 0x6e_u8, 0xfe_u8, 0x63_u8, 0x7f_u8, 0xfb_u8, 0x2e_u8, 0xf7_u8,
		0xde_u8, 0x0e_u8, 0x7c_u8, 0xd9_u8, 0x4c_u8, 0xa4_u8, 0x8d_u8, 0xb7_u8, 0x69_u8, 0xef_u8, 0xac_u8, 0x6e_u8,
		0x74_u8, 0x0c_u8, 0x85_u8, 0x75_u8, 0xdc_u8, 0x57_u8, 0x80_u8, 0xa0_u8, 0x2e_u8, 0xca_u8, 0xf4_u8, 0x8a_u8,
		0x17_u8, 0x0e_u8, 0x21_u8, 0x0e_u8, 0x7c_u8, 0x33_u8, 0xa3_u8, 0x8d_u8, 0xfe_u8, 0xb3_u8, 0xdf_u8, 0x5f_u8,
		0x7d_u8, 0x8b_u8, 0xe5_u8, 0x84_u8, 0x26_u8, 0x1a_u8, 0x3d_u8, 0x1a_u8, 0x76_u8, 0x8a_u8, 0x06_u8, 0x0d_u8,
		0xb0_u8, 0xb1_u8, 0x95_u8, 0xe9_u8, 0x14_u8, 0x61_u8, 0x3a_u8, 0xfb_u8, 0xf6_u8, 0xce_u8, 0x8b_u8, 0x5d_u8,
		0x6f_u8, 0x5a_u8, 0x91_u8, 0xc3_u8, 0x32_u8, 0x65_u8, 0xb3_u8, 0x1c_u8, 0xfa_u8, 0xfb_u8, 0xbe_u8, 0xd7_u8,
		0x2f_u8, 0xe9_u8, 0xd0_u8, 0xa8_u8, 0x24_u8, 0x0a_u8, 0x66_u8, 0xc7_u8, 0x60_u8, 0xdf_u8, 0xdc_u8, 0x83_u8,
		0x21_u8, 0xb2_u8, 0x28_u8, 0x2b_u8, 0x94_u8, 0xee_u8, 0x94_u8, 0x6d_u8, 0xa6_u8, 0x21_u8, 0x4e_u8, 0x07_u8,
		0xd1_u8, 0xe8_u8, 0x6b_u8, 0x1d_u8, 0xe9_u8, 0xd3_u8, 0x00_u8, 0xca_u8, 0xca_u8, 0x4c_u8, 0xd2_u8, 0x98_u8,
		0x7b_u8, 0xd0_u8, 0x37_u8, 0xde_u8, 0x78_u8, 0xfd_u8, 0x84_u8, 0x0e_u8, 0xf1_u8, 0x54_u8, 0x6d_u8, 0x2c_u8,
		0x26_u8, 0x82_u8, 0x53_u8, 0x37_u8, 0x01_u8, 0x01_u8, 0x23_u8, 0x67_u8, 0x4a_u8, 0x78_u8, 0xa6_u8, 0x12_u8,
		0x49_u8, 0x15_u8, 0xb9_u8, 0x25_u8, 0x87_u8, 0x06_u8, 0x8e_u8, 0xe7_u8, 0xaf_u8, 0x24_u8, 0x41_u8, 0x5e_u8,
		0x9e_u8, 0x8d_u8, 0x27_u8, 0x93_u8, 0xa6_u8, 0x80_u8, 0xae_u8, 0x72_u8, 0xa0_u8, 0x7c_u8, 0x7b_u8, 0x46_u8,
		0xd2_u8, 0x1e_u8, 0xcc_u8, 0x4e_u8, 0xb7_u8, 0xb5_u8, 0x17_u8, 0x28_u8, 0x73_u8, 0x82_u8, 0x33_u8, 0x20_u8,
		0x8e_u8, 0xfe_u8, 0xe2_u8, 0x39_u8, 0x38_u8, 0xe4_u8, 0xe7_u8, 0xf2_u8, 0xa0_u8, 0xa3_u8, 0xb9_u8, 0x76_u8,
		0x07_u8, 0xc5_u8, 0x36_u8, 0x51_u8, 0xe0_u8, 0x57_u8, 0x1a_u8, 0x49_u8, 0xf4_u8, 0x61_u8, 0xc6_u8, 0x1f_u8,
		0x48_u8, 0xf4_u8, 0x70_u8, 0x29_u8, 0xa1_u8, 0x2e_u8, 0xfb_u8, 0xba_u8, 0xfd_u8, 0x3f_u8, 0xb0_u8, 0xd0_u8,
		0x76_u8, 0xdb_u8, 0x18_u8, 0x7c_u8, 0x63_u8, 0xed_u8, 0xa1_u8, 0xe4_u8, 0xb5_u8, 0x50_u8, 0xb5_u8, 0x43_u8,
		0xa8_u8, 0x5d_u8, 0x49_u8, 0xf2_u8, 0xa4_u8, 0x07_u8, 0x96_u8, 0xf6_u8, 0x40_u8, 0xfc_u8, 0xef_u8, 0x9c_u8,
		0xc8_u8, 0x2c_u8, 0xe1_u8, 0xd0_u8, 0x70_u8, 0xcd_u8, 0x87_u8, 0x94_u8, 0x24_u8, 0xea_u8, 0xfa_u8, 0xf5_u8,
		0x56_u8, 0x39_u8, 0xeb_u8, 0x22_u8, 0xfa_u8, 0x64_u8, 0x54_u8, 0x4b_u8, 0x9d_u8, 0x40_u8, 0xb0_u8, 0x83_u8,
		0x5b_u8, 0xfa_u8, 0xb5_u8, 0x44_u8, 0x8e_u8, 0x6b_u8, 0x48_u8, 0x7e_u8, 0xfa_u8, 0x49_u8, 0xee_u8, 0x9a_u8,
		0x82_u8, 0x73_u8, 0x7f_u8, 0x25_u8, 0xb1_u8, 0x0e_u8, 0x06_u8, 0x43_u8, 0xf4_u8, 0xaa_u8, 0xd4_u8, 0x92_u8,
		0x72_u8, 0x7f_u8, 0xf2_u8, 0xb5_u8, 0x8f_u8, 0x4b_u8, 0xac_u8, 0x9b_u8, 0x24_u8, 0xaf_u8, 0x28_u8, 0xee_u8,
		0x48_u8, 0xd4_u8, 0x39_u8, 0x68_u8, 0x8f_u8, 0x59_u8, 0x61_u8, 0x2c_u8, 0xaf_u8, 0x93_u8, 0x0b_u8, 0xb2_u8,
		0x86_u8, 0xa2_u8, 0x3e_u8, 0x21_u8, 0xdb_u8, 0x78_u8, 0x7e_u8, 0x9e_u8, 0xdb_u8, 0xcc_u8, 0x46_u8, 0xb9_u8,
		0x97_u8, 0x49_u8, 0x0c_u8, 0x2c_u8, 0x32_u8, 0xab_u8, 0x3d_u8, 0x39_u8, 0xab_u8, 0x44_u8, 0x7b_u8, 0x7c_u8,
		0xaf_u8, 0xf3_u8, 0x32_u8, 0x0d_u8, 0xcc_u8, 0x5b_u8, 0xad_u8, 0x42_u8, 0x57_u8, 0xf2_u8, 0x0d_u8, 0x2f_u8,
		0x1b_u8, 0xe3_u8, 0xbf_u8, 0xf2_u8, 0xe3_u8, 0xe7_u8, 0xb4_u8, 0x9a_u8, 0x29_u8, 0x37_u8, 0x78_u8, 0x4a_u8,
		0x11_u8, 0xcd_u8, 0x9f_u8, 0xcc_u8, 0x6e_u8, 0xbb_u8, 0xdc_u8, 0x45_u8, 0xb0_u8, 0xdd_u8, 0x0b_u8, 0x83_u8,
		0xc0_u8, 0xc0_u8, 0x0d_u8, 0x51_u8, 0xbc_u8, 0xbb_u8, 0x75_u8, 0x12_u8, 0x6a_u8, 0x85_u8, 0xba_u8, 0x71_u8,
		0x80_u8, 0x5d_u8, 0x9b_u8, 0x6c_u8, 0xa4_u8, 0x93_u8, 0xf4_u8, 0xae_u8, 0xba_u8, 0x28_u8, 0x82_u8, 0xd0_u8,
		0x56_u8, 0x79_u8, 0xdc_u8, 0x39_u8, 0x6d_u8, 0xbc_u8, 0x49_u8, 0x62_u8, 0x7d_u8, 0x51_u8, 0x60_u8, 0xaa_u8,
		0x8d_u8, 0x01_u8, 0xd9_u8, 0x15_u8, 0xd0_u8, 0x9c_u8, 0xf9_u8, 0x36_u8, 0x5f_u8, 0x82_u8, 0x1f_u8, 0x2a_u8,
		0xfc_u8, 0xd6_u8, 0xc1_u8, 0x18_u8, 0x87_u8, 0xd8_u8, 0x89_u8, 0x49_u8, 0x75_u8, 0x29_u8, 0xfe_u8, 0xbc_u8,
		0x35_u8, 0x37_u8, 0x54_u8, 0xec_u8, 0x0e_u8, 0x41_u8, 0x9a_u8, 0xec_u8, 0x45_u8, 0x37_u8, 0xf7_u8, 0x46_u8,
		0xbd_u8, 0x17_u8, 0x06_u8, 0xb3_u8, 0xf1_u8, 0xc7_u8, 0x70_u8, 0x9a_u8, 0x2b_u8, 0x5a_u8, 0x13_u8, 0x3a_u8,
		0x58_u8, 0xfc_u8, 0xb3_u8, 0x2b_u8, 0xd0_u8, 0x16_u8, 0x07_u8, 0x47_u8, 0xc1_u8, 0xd1_u8, 0x4b_u8, 0x7d_u8,
		0x77_u8, 0x17_u8, 0xd9_u8, 0x34_u8, 0x5a_u8, 0x09_u8, 0xd2_u8, 0x8c_u8, 0xfc_u8, 0x6e_u8, 0x39_u8, 0x59_u8,
	];

	#[test]
	fn bad_version_if_first_byte_is_not_a_3() {
		let handshake = Handshake::new(PeerType::Server);
		let input = [4_u8];

		match handshake.process_bytes(&input) {
			Ok(_) => panic!("No error was returned"),
			Err(HandshakeError::BadVersionId) => {}
		}
	}

	#[test]
	fn can_accept_jw_player_example_p0_and_p1() {
		let handshake = Handshake::new(PeerType::Server);
		let (handshake, s0_and_s1) = handshake.generate_outbound_p0_and_p1();

		assert_eq!(s0_and_s1.len(), 1537, "Expected s0_and_s1 to be 1537 in length");
		assert_eq!(&s0_and_s1[0..1], [3_u8], "Expected s0 to be a 3");

		let (handshake, p0_response) = match handshake.process_bytes(&JWPLAYER_C0) {
			Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP1(h),
				response_bytes,
			}) => (h, response_bytes),
			other => panic!("Unexpected response of {:?}", other),
		};

		assert_eq!(p0_response.len(), 0, "Empty p0 response expected");

		let (handshake, p1_response) = match handshake.process_bytes(&JWPLAYER_C1) {
			Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP2(h),
				response_bytes,
			}) => (h, response_bytes),
			other => panic!("Unexpected response of {:?}", other),
		};

		assert_eq!(p1_response.len(), 1536, "Expected 1536 bytes as p1 response");
		// The original-handshake fallback would echo C1; FP9 answers with a signed P2.
		assert_ne!(
			p1_response[..],
			JWPLAYER_C1[..],
			"Expected the FP9 digest to be recognized"
		);

		let remaining_bytes = match handshake.process_bytes(&s0_and_s1[1..]) {
			Ok(HandshakeStep::Completed {
				response_bytes: _,
				remaining_bytes,
			}) => remaining_bytes,
			other => panic!("Unexpected response of {:?}", other),
		};

		assert_eq!(remaining_bytes.len(), 0, "Expected no remaining bytes");
	}

	#[test]
	fn can_handshake_with_client_sending_original_rtmp_specification_handshake() {
		// For this test to be accurate, bytes 4-7 must be zeros, just like the spec calls for
		let mut c0_and_c1 = [0_u8; RTMP_PACKET_SIZE + 1];
		c0_and_c1[0] = 3;
		rand::fill(&mut c0_and_c1[9..RTMP_PACKET_SIZE + 1]);

		let handshake = Handshake::new(PeerType::Server);
		let (handshake, s0_and_s1) = handshake.generate_outbound_p0_and_p1();

		let (handshake, s2) = match handshake.process_bytes(&c0_and_c1) {
			Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP2(h),
				response_bytes,
			}) => (h, response_bytes),
			other => panic!("Unexpected response of {:?}", other),
		};

		assert_eq!(&s2[..], &c0_and_c1[1..], "Expected s2 value matching our c1");

		let remaining_bytes = match handshake.process_bytes(&s0_and_s1[1..]) {
			Ok(HandshakeStep::Completed {
				response_bytes: _,
				remaining_bytes,
			}) => remaining_bytes,
			other => panic!("Unexpected response of {:?}", other),
		};

		assert_eq!(remaining_bytes.len(), 0, "Expected no remaining bytes");
	}

	#[test]
	fn can_handshake_with_itself() {
		// This is the best way to verify we can handle the fp9 handshake method
		// without reimplementing the exact algorithims for the test.

		let client = Handshake::new(PeerType::Client);
		let server = Handshake::new(PeerType::Server);

		let (client, c0_and_c1) = client.generate_outbound_p0_and_p1();

		let (server, s0_s1_and_s2) = match server.process_bytes(&c0_and_c1[..]) {
			Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP2(h),
				response_bytes,
			}) => (h, response_bytes),
			x => panic!("Unexpected process_bytes response: {:?}", x),
		};

		let c2 = match client.process_bytes(&s0_s1_and_s2[..]) {
			Ok(HandshakeStep::Completed { response_bytes, .. }) => response_bytes,
			x => panic!("Unexpected s0_s1_and_s2 process_bytes response: {:?}", x),
		};

		match server.process_bytes(&c2[..]) {
			Ok(HandshakeStep::Completed { .. }) => {}
			x => panic!("Unexpected process_bytes response: {:?}", x),
		}
	}

	#[test]
	fn sends_outbound_p0_p1_if_p0_received_and_outbound_p0_and_p1_not_yet_sent() {
		let handshake = Handshake::new(PeerType::Server);
		let input = [3_u8];

		let response = match handshake.process_bytes(&input) {
			Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP1(_),
				response_bytes,
			}) => response_bytes,
			x => panic!("Unexpected process_bytes response: {:?}", x),
		};

		assert_eq!(response.len(), 1537, "Unexpected length of response");
	}
}

#[cfg(test)]
mod test;
