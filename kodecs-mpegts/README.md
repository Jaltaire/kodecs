# kodecs-mpegts

A sans-io MPEG transport stream engine for 188-byte packets. The caller owns
I/O, clocks and delivery. The crate reads and writes packets, reassembles
sections and PES, recovers PCR timing and schedules output on a T-STD grid.

## Reading a stream

Feed [`Demux`] one chunk at a time with its monotonic arrival and optional
sender wall time. Drain whole packets before discarding the consumed prefix.
For inputs that may use 192- or 204-byte packets, call [`Framer::probe`] on
the opening bytes first.

```rust
use kodecs_mpegts::{Arrival, Demux, NULL_PACKET, pcr_packet};
use std::time::Instant;

let mut demux = Demux::default();
let time = Arrival { arrival: Instant::now(), sent: None };
let bytes = [pcr_packet(42, 27_000_000)?, NULL_PACKET.to_vec()].concat();
for chunk in bytes.chunks(100) {
    demux.push(chunk, time);
    while let Some(packet) = demux.next() {
        assert_eq!(packet.pcrs[&42].sample.ticks, 27_000_000);
    }
    demux.drain();
}
demux.finish();
# Ok::<(), kodecs_mpegts::Error>(())
```

Use one shared [`Staging`] budget per program for [`Header`], [`Pes`] and
[`Sections`]. A [`video::Assembly`] takes ownership of PES reservations.
Time one access unit at a time with [`video::Clock`], supplying retained
parameter sets when `bootstrap` requests them and calling `commit` after
accepting the picture. Explicit PTS values use 90 kHz ticks. PCR samples use
27 MHz ticks.

## Writing a stream

Build program tables with [`psi`] and packetize sections and PES before
queueing them on a [`Schedule`]. Use `Schedule<()>` when no delivery data
is needed. Otherwise call [`Schedule::complete`] for each item carried by the
next unit. [`schedule::Slot::layout`] returns each batch at the packet count
through which its bytes have gone out, including clock and padding packets.
Assign continuity counters with [`number`] in that final wire order.
