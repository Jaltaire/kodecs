/// A small deterministic generator, so the tests need no dependency.
pub(crate) struct Rng(u64);

impl Rng {
	pub(crate) fn new(seed: u64) -> Self {
		Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
	}

	pub(crate) fn next(&mut self) -> u64 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 7;
		self.0 ^= self.0 << 17;
		self.0
	}

	pub(crate) fn below(&mut self, n: u64) -> u64 {
		self.next() % n
	}
}
