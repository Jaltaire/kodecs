use std::fmt::{self, Debug, Formatter};

use rand::{CryptoRng, RngExt, SeedableRng, distr::StandardUniform, prelude::Distribution, rngs::StdRng};

/// Every protocol-visible random value: socket ids, sequence numbers, cookie keys, salts, and
/// stream keys. Seeded once from the driver's source, so a seeded source replays a session.
/// `Debug` hides its state, which would predict every key it draws next.
#[derive(PartialEq, Eq)]
pub(crate) struct Rng(StdRng);

impl Rng {
	pub(crate) fn from_source(source: &mut (impl CryptoRng + ?Sized)) -> Self {
		Self(StdRng::from_rng(source))
	}

	/// An independent generator for a connection or session to own.
	pub(crate) fn fork(&mut self) -> Self {
		Self(StdRng::from_rng(&mut self.0))
	}

	pub(crate) fn random<T>(&mut self) -> T
	where
		StandardUniform: Distribution<T>,
	{
		self.0.random()
	}
}

impl Debug for Rng {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str("Rng")
	}
}

/// A generator with a fresh fixed seed per call, so a test draws distinct keys yet replays: the
/// seeds count per thread, and the test harness runs each test on its own.
#[cfg(test)]
pub(crate) fn test_rng() -> Rng {
	thread_local! {
		static SEED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
	}
	Rng(StdRng::seed_from_u64(SEED.replace(SEED.get() + 1)))
}
