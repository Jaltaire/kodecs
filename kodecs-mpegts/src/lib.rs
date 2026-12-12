#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(
	not(test),
	deny(
		clippy::unwrap_used,
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects,
		clippy::await_holding_lock
	)
)]

mod clock;
pub mod damage;
mod demux;
mod descriptor;
mod error;
pub mod health;
pub mod mux_rate;
mod packet;
mod pes;
pub mod psi;
pub mod release_clock;
pub mod schedule;
pub mod si;
pub mod step;
mod unclaimed;
pub mod video;
mod write;

pub use clock::*;
pub use demux::*;
pub use descriptor::*;
pub use error::{Error, Result};
pub use packet::*;
pub use pes::*;
pub use schedule::Schedule;
pub use si::{SI_PIDS, is_complete_section};
pub use step::{Restart, Step};
pub use unclaimed::Unclaimed;
pub use write::*;

#[cfg(test)]
mod fixture;
