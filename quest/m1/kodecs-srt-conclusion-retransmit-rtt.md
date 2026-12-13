# [S] Start a kodecs-srt caller's first RTT sample at the answered conclusion

## Goal

A caller whose first conclusion is lost starts its connection with an RTT
measured from the conclusion the listener answered, not from the first one.

## Plan

`StartedInitiator::finish_hsv5_initiation` (`kodecs-srt/src/protocol/pending_connection/hsv5.rs`)
sets `rtt: now - self.initiate_time`, and `initiate_time` is when the first
conclusion was sent. If it is lost and resent 250 ms later over a 20 ms round
trip, the connection starts at about 270 ms RTT, keeping early retransmission
and NAK timeouts too slow until ACKACK samples pull the smoothed RTT down.

Keep `socket_start_time` at the first conclusion (the listener anchors the
caller's clock there), but measure the RTT sample from the latest
`Connect<ConclusionWait>::retransmit(now)`. Test it like
`retransmitted_conclusion_carries_the_callers_clock`: lose the first
conclusion, answer the retransmission, and assert the connection's initial RTT.

Found by review of [moq-dev/kodecs#318](https://github.com/moq-dev/kodecs/pull/318).
