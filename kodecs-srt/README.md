# kodecs-srt

Sans-io [SRT](https://github.com/Haivision/srt) (Secure Reliable Transport) in live mode, in pure Rust: the HSv5 caller and listener handshakes, stream IDs, AES encryption under a passphrase, negotiated TSBPD latency, ACK/NAK retransmission, too-late packet drop, and statistics.
Pass datagrams from your UDP socket and the time since a fixed monotonic origin
to the state machines. Use `Instant::from_elapsed` with that same origin for the
listener, connections and timers. Send the datagrams they return.
The [migration guide](MIGRATE.md) covers API changes for drivers.

A fork of [srt-protocol](https://crates.io/crates/srt-protocol) 0.4.4 from [srt-rs](https://github.com/rosalyntg/srt-rs), with rendezvous and file mode deleted.
The crate docs describe how the fork handles malformed packets and bounds work and buffering.
[moq-srt](https://crates.io/crates/moq-srt) uses it to bridge SRT to Media over QUIC.

Licensed under [Apache-2.0](LICENSE), as the upstream crate is.
