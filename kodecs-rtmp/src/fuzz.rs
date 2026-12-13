//! Test support, enabled by the `fuzz` feature: the fuzz target bodies and their seeds.
//!
//! `amf0` reads an RTMP AMF0 message through the borrowed views a session uses, walking every
//! value a peer supplied, and checks that it allocates nothing: the views keep the encoded bytes
//! instead of a node per value, so heap traffic stays independent of what the peer sends.
//!
//! `rtmp_chunk` round-trips interleaved chunk streams written by an encoder independent of
//! `ChunkSerializer`, and feeds the chunk decoder hostile bytes, checking it stays within its
//! limits.
//!
//! `rtmp_handshake` feeds either side of the handshake hostile bytes or a real peer, checking it
//! consumes exactly the handshake's packets and completes with every valid peer.
//!
//! `session` feeds a peer's bytes, split into reads, through the handshake and then a server or
//! client session, answering each request it raises by accepting, rejecting, or stopping as the
//! input chooses. It checks that the decoder's retained state stays within its own limits and
//! that everything the session sends back decodes.
//!
//! The bodies live here rather than in `fuzz/fuzz_targets/` so the tests replay them on stable,
//! and so they can reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for the workflow.

mod amf0;
mod chunk;
mod handshake;
mod session;

pub use self::amf0::amf0;
pub use self::chunk::rtmp_chunk;
pub use self::handshake::rtmp_handshake;
pub use self::session::session;
pub use crate::amf0::allocation::Counting;

/// One fuzz target body: it returns whether the input decoded.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[
	("amf0", amf0),
	("rtmp_chunk", rtmp_chunk),
	("rtmp_handshake", rtmp_handshake),
	("session", session),
];

/// One input to start a target from.
pub struct Seed {
	/// The target it feeds, a key of [`TARGETS`].
	pub target: &'static str,
	/// The input, selector byte included.
	pub data: Vec<u8>,
}

/// One side of captured connections, handshake included, each with the [`session`] mode that
/// receives it. `src/fuzz/captures/README.md` says how they were recorded; they sit under `src/`
/// because the published crate leaves out the nested `fuzz/` package.
const CAPTURES: &[(u8, &[u8])] = &[
	(0, include_bytes!("fuzz/captures/ffmpeg-publisher.bin")),
	(0, include_bytes!("fuzz/captures/ffmpeg-player.bin")),
	(1, include_bytes!("fuzz/captures/ffmpeg-server-play.bin")),
	(2, include_bytes!("fuzz/captures/ffmpeg-server-publish.bin")),
];

/// The starting corpus: AMF0 commands and metadata, chunk streams, handshakes, and the peer's
/// side of whole connections, from ffmpeg and synthesized to reach every session path.
pub fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();
	seeds.extend(amf0::seeds());
	seeds.extend(chunk::seeds());
	seeds.extend(handshake::seeds());
	seeds.extend(session::seeds());
	seeds
}

/// A fixed pseudorandom sequence per seed, so a failing input replays.
struct Rng(u32);

impl Rng {
	fn new(seed: u8) -> Self {
		// Never zero, which xorshift would never leave.
		Self(u32::from(seed) | 0x100)
	}

	/// The next value, by xorshift32.
	fn draw(&mut self) -> usize {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 17;
		self.0 ^= self.0 << 5;
		self.0 as usize
	}
}

/// Read lengths that `split` seeds: up to `split * 16` bytes each, or everything at once when
/// it is zero.
struct Splits {
	split: u8,
	rng: Rng,
}

impl Splits {
	fn new(split: u8) -> Self {
		Self {
			split,
			rng: Rng::new(split),
		}
	}

	/// The next read's length, given `available` bytes waiting.
	fn length(&mut self, available: usize) -> usize {
		match self.split {
			0 => available,
			split => (1 + self.rng.draw() % (usize::from(split) * 16)).min(available),
		}
	}
}

/// Split `input` into reads whose lengths `split` seeds, or one read when it is zero.
fn reads(split: u8, mut input: &[u8]) -> impl Iterator<Item = &[u8]> {
	let mut splits = Splits::new(split);
	std::iter::from_fn(move || {
		if input.is_empty() {
			return None;
		}
		let (read, rest) = input.split_at(splits.length(input.len()));
		input = rest;
		Some(read)
	})
}

#[cfg(test)]
mod test;
