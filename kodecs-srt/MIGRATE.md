# Migrating kodecs-srt

## kodecs-srt 0.4 -> 0.5

- Pass an RNG as the last argument of `MultiplexListener::new` and `Connect::new`:
  `&mut rand::rng()` in production, or a seeded `StdRng` to replay a session. They draw
  socket ids, sequence numbers, cookie keys, and encryption keys from it.
- `next_timer` no longer wakes a quiet connection every NAK period. A driver that slept
  until it and acted on what was due needs no change; one that relied on the periodic
  wakeups for its own work must schedule that itself.
- Match `OptionsError::SendBufferMin` if you match `OptionsError` exhaustively, and keep
  `sender.buffer_size` at 46592 bytes or more.
- Match `Action::RejectConnection(id, reason, (packet, to))`: send `packet` without
  unwrapping an `Option`, and read why the caller was refused from `reason` instead of
  parsing the refusal's handshake type.
- Remove match arms for `OptionsError::{LocalPortRequiredToListen, MismatchedAddressFamilies,
  InvalidRemoteAddress, InvalidLocalAddress, InvalidStreamId}` and
  `PacketParseError::BadFilter`; nothing returned them. The first four were socket-address
  checks, and the driver owns the socket addresses now. A handshake filter extension is
  still refused as `CoreRejectReason::Filter`, and a standalone one with
  `UnsupportedSrtExtensionType`.
- Pass the current time to `Connect<ConclusionWait>::retransmit(now)`, the same clock you
  pass to `handle_packet`. `Connect<InductionWait>::retransmit()` is unchanged.

## kodecs-srt 0.3 -> 0.4

`caller::Connect` is `Connect<S>`. The handshake moves through `Configured`
(what `Connect::new` returns), `InductionWait`, and `ConclusionWait`, and each
step consumes the handshake. `ConnectionResult` and `handle_tick` are gone.

| 0.3 | 0.4 |
| --- | --- |
| First `handle_tick()` | `start()`, which returns `(Connect<InductionWait>, (Packet, SocketAddr))`; send the packet |
| Later `handle_tick()` on a retransmit timer | `retransmit()` on the `InductionWait` or `ConclusionWait` handshake |
| `handle_packet(packet, now)` returning `ConnectionResult` | `handle_packet(packet, now)` returning `caller::InductionStep` or `caller::ConclusionStep`, depending on the state |

Match the step and keep the handshake it hands back:

- `InductionStep::Concluding(next, packet)`: send `packet` and continue with
  `next`, which is in `ConclusionWait`.
- `ConclusionStep::Connected(connection)`: the handshake is done.
- `ConclusionStep::Rejected(reject)` replaces `ConnectionResult::Reject`.
- `Pending(next)` replaces `NoAction`, and `NotHandled(next, error)` hands
  back the handshake with the error.
- `Failure(error)` ends the handshake.

`ConnectError::{ExpectedHsReq, ExpectedNoExtFlags, ExpectedAccessControlResponse}`
are gone; remove match arms for them.

## kodecs-srt 0.2 -> 0.3

0.3 removes options `kodecs-srt` never read and statistics it never populated. SRT wire
behavior is unchanged.

### Removed options

- `options::Connect` and `SocketOptions::connect` are gone. Bind the socket, time out the
  connect, and set linger, IP TTL, and UDP buffer sizes in your driver, which owns the
  socket. With them go `OptionsError::{InvalidIpTtl, UdpReceiveBufferTooLarge,
  UdpSenderBufferTooLarge}`, so UDP buffers larger than the flow window no longer fail
  validation.
- `options::Receiver::{reorder_tolerance_max, drift_tracer}` and
  `options::Sender::intensive_retransmission` are gone; drop them from struct literals.

### Removed statistics

These fields were always zero; delete reads of them:

- `SocketStatistics::{rx_clock_drift_mean, rx_clock_drift_stddev, tx_buffer_time,
  tx_unique_bytes, tx_retransmit_bytes, tx_snd_period, tx_flow_window,
  tx_unacknowledged_data, tx_average_rtt, rx_average_rtt, tx_bandwidth, rx_bandwidth,
  tx_buffer_available_bytes, rx_buffer_available_bytes, rx_acknowledged_data,
  rx_acknowledged_bytes, rx_belated_time}`
- `ListenerStatistics::{rx_bytes, tx_bytes, delegated_bytes, cx_accepted}`

### Calls that changed

- `caller::Connect::handle_tick(now)` is `handle_tick()`.

## kodecs-srt 0.1 -> 0.2

### Moved paths

| 0.1 | 0.2 |
| --- | --- |
| `protocol::pending_connection::connect::Connect` | `caller::Connect` |
| `protocol::pending_connection::{ConnectionResult, ConnectionReject, ConnectError, ConclusionError}` | `caller::{ConnectionResult, ConnectionReject, ConnectError, ConclusionError}` |
| `packet::Unsupported` | `caller::Unsupported` |
| `protocol::pending_connection::{AccessControlRequest, AccessControlResponse}` | `listener::{AccessControlRequest, AccessControlResponse}` |
| `packet::{RejectReason, CoreRejectReason, ServerRejectReason}` | `access::{RejectReason, CoreRejectReason, ServerRejectReason}` |
| `settings::{KeySize, MediaDirection, Passphrase}` | `options::{KeySize, MediaDirection, Passphrase}` |
| `settings::SocketId` | `packet::SocketId` |

### Calls that changed

- `Connect::new(remote, local_ip, settings, stream_id)` drops its last argument, the
  starting sequence number, and picks one at random.
- Build options as a `SocketOptions` struct, starting from `SocketOptions::default()`,
  and validate them with `ConnInitSettings::try_from(options)`. `SocketOptions::new`
  and its `Valid` builder (`with`, `set`, `into_value`) are gone, as are `OptionsOf`
  and `CompositeValidation`. The `Validation` trait (`is_valid`, `try_validate`) is
  private; `ConnInitSettings::try_from(options)` validates instead.
- `ConnectError::{HandshakeExpected, InductionExpected, ConclusionExpected}` no longer
  carry the packet that arrived instead.

### What is now private

Drivers pass these through without naming them, so nothing replaces them:

- The `protocol` module, `connection::status`, and the `modular_num!` macros.
- Every packet type but `Packet`, `DataPacket`, `ControlPacket`, `SocketId`,
  `PacketParseError`, `ReceivePacketError`, and `ReceivePacketResult`. `DataPacket` and
  `ControlPacket` have no public fields; a packet's public methods are `parse`,
  `serialize`, and `dest_sockid`.
- `settings::{CipherSettings, KeyMaterialRefreshSettings, KeyMaterialRefreshSettingsError}`
  and every `ConnInitSettings` field.
- `Connection::handshake`, and the `ConnectionSettings` fields a connection keeps for
  itself: `remote_sockid`, `local_sockid`, `socket_start_time`, `init_seq_num`,
  `max_recv_payload_size`, `max_flow_size`, `peer_last_seen`, `cipher`, `bandwidth`, and
  `statistics_interval`.

### Defaults

`options::Sender::buffer_size` defaults to libsrt's 8192 packets of a 1500-byte MSS's
payload (`8192 * 1456` bytes) instead of 32 packets. A driver that raised it to stop a
large keyframe stalling the sender can drop its override.

### Logging

kodecs-srt logs through `tracing` instead of `log`. A `tracing` subscriber sees its
events directly, with `socket_id`, `peer`, `local`, and `reason` fields. A `log`-only
logger sees nothing unless it installs a `tracing` subscriber that forwards to `log`,
or enables `tracing`'s `log` feature.
