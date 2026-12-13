# [S] Skip a partial message when a kodecs-srt receiver resynchronizes onto it

## Goal

After an empty `kodecs-srt` receiver resynchronizes past its forward window, the
messages behind the first one arrive without delay, even when the arriving
packet is the middle or last fragment of a message.

## Plan

[PR 319](https://github.com/moq-dev/kodecs/pull/319) taught an empty receiver
to jump `seqno0` to a packet that arrives past its buffer
(`kodecs-srt/src/protocol/receiver/buffer.rs`) instead of aborting. When that
packet is not a message's first fragment, the receiver can never complete the
message, but it keeps the fragments until the message's too-late deadline
passes. Every complete message behind it waits that long. Claude raised this as a
review note on PR 319.

On a resync onto a fragment that isn't first, drop the fragments up to the next
message boundary right away and count them in `rx_dropped_data`, as the
resync already counts the skipped gap. Then release the next whole message
immediately. Cover it with a buffer unit test that resyncs onto a middle
fragment followed by a whole message, which must release with no added delay.
The test must fail without the fix.

## Related

- [PR 319](https://github.com/moq-dev/kodecs/pull/319): the resync this refines.
