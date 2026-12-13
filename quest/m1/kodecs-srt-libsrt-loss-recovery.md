# [M] Recover kodecs-srt's lost retransmissions and tail losses against libsrt

## Goal

`kodecs-srt` delivers every message to and from libsrt 1.5 over a lossy link
within the negotiated latency, so the live interop tests run with 5% loss each
way (`LOSS` in `kodecs-srt/tests/interop.rs`, now 0) and pass every Nightly.

## Plan

Found by `just interop` in
[moq-dev/kodecs#284](https://github.com/moq-dev/kodecs/pull/284) at 5% loss on
loopback, 200 ms latency, 0.1 ms RTT; every lossless case passes.

- Sending to libsrt (`srt-live-transmit` or `ffmpeg` receiving): libsrt
  reported 33 lost, 28 retransmissions received, 19 of them belated, and 23
  packets dropped, though each NAK was answered within 10 ms. libsrt NAKs each
  loss once, so a retransmission it judges belated is never asked for again.
  Our sender already keeps a per-packet retransmission deadline
  (`RetransmitRto` in `src/protocol/sender/buffer.rs`), so start from why
  libsrt counts prompt retransmissions as belated: its TSBPD base from our
  handshake timestamp, which `Connect::start` leaves at zero, is the first
  suspect, then the timestamps and retransmit flag our retransmissions carry.
  Then check that a dropped retransmission is resent before the deadline
  passes, as libsrt's `FASTREXMIT` (`checkRexmitTimer` in `srtcore/core.cpp`)
  would.
- Receiving from libsrt's caller: a lost final packet is never recovered (a
  dropped packet mid-stream is, which the interop tests now check). With no
  later packet the receiver can't see the gap, so recovery rests on libsrt's
  sender timer; find what keeps it from firing against our receiver.
- Before turning loss on, have the receive tests watch `srt-live-transmit`'s
  stderr from inside `transfer_until` instead of blocking in `Peer::wait_for`,
  so the listener still answers a retransmitted conclusion request when its
  response is lost.
- Fix both at the root, then set `LOSS` back to 0.05 and drop its comment.
