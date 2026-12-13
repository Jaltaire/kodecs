//! Sans-io [SRT](https://github.com/Haivision/srt) in live mode: the HSv5 caller and
//! listener handshakes, stream IDs and their access-control syntax, negotiated TSBPD
//! latency, AES-CTR encryption under a passphrase, ACK/NAK retransmission, too-late packet
//! drop, and statistics.
//!
//! Nothing here touches a socket or a clock. Feed [`listener::MultiplexListener`],
//! [`caller::Connect`], and [`connection::DuplexConnection`]
//! the datagrams you receive and the current [`Instant`], and send the
//! datagrams they return. Use [`Instant::from_elapsed`] with the time elapsed since a
//! fixed monotonic origin shared by the listener, its connections, and their timers.
//!
//! All state machine calls return without waiting. Start with
//! [`listener::MultiplexListener::handle_input`] for a shared listener socket or
//! [`caller::Connect::start`] for an outgoing call. Once the handshake succeeds, drive
//! [`connection::DuplexConnection::handle_input`] for each connection.
//!
//! # Fork
//!
//! Modified from [`srt-protocol`](https://crates.io/crates/srt-protocol) 0.4.4
//! ([srt-rs](https://github.com/rosalyntg/srt-rs) at
//! [`d4c08ac4`](https://github.com/rosalyntg/srt-rs/commit/d4c08ac471), still its latest
//! commit on 2026-12-04, with no published advisories), Apache-2.0, by Russell Greene
//! and the srt-rs contributors; see LICENSE. It was forked for moq-dev/moq's `moq-srt`
//! and changed as follows:
//! - deleted rendezvous, file-mode congestion, and the URI and socket options that only
//!   those used. A peer asking for one is refused with libsrt's reject reason before access
//!   control.
//! - refuses key material it can't use with libsrt's reason, where upstream panicked: keys
//!   for a listener without a passphrase, none for one with, or a response in place of a
//!   request. A listener keys at the caller's size, as libsrt's responder does, and a key
//!   refresh must keep the connection's salt and size, so it never derives the passphrase
//!   key again. Keys are wrapped with RustCrypto's `aes-kw` instead of a port of OpenSSL's.
//! - parses every field as hostile: no panics on short, unknown, or contradictory input,
//!   and work bounded by the buffers rather than by what a peer names. Unknown control
//!   types, extensions, and post-handshake SRT control packets are errors or ignored;
//!   NAK and drop-request ranges cost at most the buffer, whatever their span or order.
//! - answers inductions statelessly with keyed SYN cookies and expires silent sessions,
//!   so a listener keeps no state for an address that never completes a handshake.
//! - refuses a peer's maximum packet size below 76 bytes, which upstream looped on.
//! - fixed sequence-number arithmetic across the 31-bit wrap in the receive buffer.
//! - takes time as a caller-supplied [`Instant`].
//! - exposes only what a driver names, defaults the sender buffer to libsrt's 8192
//!   packets instead of 32, and logs through `tracing`, with a peer's malformed or
//!   unsolicited packets at debug and counted in [`statistics::SocketStatistics`].

#![warn(missing_docs)]
// Time and randomness come only from the driver. See clippy.toml.
#![deny(clippy::disallowed_methods, clippy::disallowed_types)]
// The public API is what a driver names; everything else stays crate-private.
#![warn(unreachable_pub, unnameable_types)]

mod instant;
pub use instant::Instant;

/// Stream id access-control syntax and the reasons a handshake is refused.
pub mod access;
pub mod caller;
/// An open connection's state machine.
pub mod connection;
#[cfg(any(test, feature = "fuzz"))]
pub mod fuzz;
/// The listener, which multiplexes handshakes and connections on one socket.
pub mod listener;
/// Socket options, as libsrt names them.
pub mod options;
/// The datagram a driver parses and serializes.
pub mod packet;
mod protocol;
mod rng;
/// Validated options for the listener and caller.
pub mod settings;
/// Connection and listener statistics.
pub mod statistics;
#[cfg(test)]
mod tests;
