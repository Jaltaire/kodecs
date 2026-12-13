use rand::Rng;
use rand::distr::{Distribution, StandardUniform};

use std::fmt;

/// A newtype wrapper for strongly-typed SocketIDs
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
pub struct SocketId(pub u32);

/// Never zero, which a handshake reserves for a peer that doesn't know the socket yet.
impl Distribution<SocketId> for StandardUniform {
	fn sample<R: Rng + ?Sized>(&self, rng: &mut R) -> SocketId {
		loop {
			if let Some(id) = std::num::NonZeroU32::new(rng.next_u32()) {
				return SocketId(id.get());
			}
		}
	}
}

impl fmt::Debug for SocketId {
	fn fmt(&self, f: &mut fmt::Formatter) -> Result<(), fmt::Error> {
		write!(f, "SRT#{:08X}", self.0)
	}
}
