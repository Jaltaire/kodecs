// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! SPA direction.

#[derive(Copy, Clone, PartialEq, Eq)]
pub struct Direction(crate::spa::sys::spa_direction);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl Direction {
	pub const Input: Self = Self(crate::spa::sys::SPA_DIRECTION_INPUT);
	pub const Output: Self = Self(crate::spa::sys::SPA_DIRECTION_OUTPUT);

	pub fn from_raw(raw: crate::spa::sys::spa_direction) -> Self {
		Self(raw)
	}

	pub fn as_raw(&self) -> crate::spa::sys::spa_direction {
		self.0
	}

	/// Return a new [`Direction`] in the opposite direction, turning Input to Output, and Output to Input.
	///
	/// An unknown/invalid direction is unchanged.
	pub fn reverse(&self) -> Self {
		match *self {
			Self::Input => Self::Output,
			Self::Output => Self::Input,
			_ => *self,
		}
	}
}

impl std::fmt::Debug for Direction {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let name = format!(
			"Direction::{}",
			match *self {
				Self::Input => "Input",
				Self::Output => "Output",
				_ => "Unknown",
			}
		);
		f.write_str(&name)
	}
}
