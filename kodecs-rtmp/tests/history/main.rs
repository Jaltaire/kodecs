//! Bounded `klaw::history` model checks of real RTMP sessions: every sequence of application
//! calls and peer messages up to a depth, each replayed on fresh sessions.
//!
//! - [`pair`] connects a real client to a real server, so their lifecycles must agree.
//! - [`client`] drives a real client against a scripted, possibly misbehaving server.
//! - [`server`] drives a real server against a scripted, possibly misbehaving client.

mod client;
mod pair;
mod server;
mod wire;
