# [S] Keep a kodecs-srt receiver open after the sender drops past its full buffer

## Goal

A receiver whose application stalls long enough that the sender drops more
than a receive buffer's worth of packets as too late resumes the stream at the
sender's next packet instead of aborting the connection.

## Plan

Decided 2026-12-13 (maintainer, /quest-run): ✅ resynchronize an empty receiver on the sender's next packet and count the gap as dropped (rejected: keep closing the connection like libsrt), because it needs no wire change.

Found by the stateful simulation in
[moq-dev/kodecs#284](https://github.com/moq-dev/kodecs/pull/284): a 256-packet
receive buffer, 120 ms latency, and a 1 s application stall close the receiver
at the stall's end. The sender drops the packets the full receiver refused as
too late and announces nothing (its `Drop` action in `Sender::on_snd_event`
only counts them). Once the application drains the buffer, the next packet
lies at least the buffer's capacity past `seqno0` with the buffer empty, and
`ReceiveBuffer::push_packet` returns `SequenceDiscrepancy`, which aborts the
connection.

libsrt 1.5.6 behaves the same: its sender's `sndDropTooLate` sends no
`UMSG_DROPREQ`, its live receiver ignores drop requests for the buffer
(`processCtrlDropReq` only clears its loss lists), and it breaks the connection
on the same gap ("SEQUENCE DISCREPANCY", `srtcore/core.cpp`). So a fix goes
past libsrt and has to work with senders that give no notice, which rules out
drop requests.

- In live mode with too-late packet drop, an empty receiver that gets a packet
  past its capacity moves `seqno0` to that packet, counts the skipped range as
  dropped, and keeps the connection, instead of `SequenceDiscrepancy`. Keep
  the existing bound for packets more than `SeqNumber::MAX_DIFF` away.
- Add the stall as a `src/tests/stateful.rs` scenario asserting the stream
  resumes and every missing message is counted as dropped.
