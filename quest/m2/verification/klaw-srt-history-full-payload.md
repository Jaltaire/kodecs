# [XS] Check the full released payload in the SRT history model

## Goal

The `klaw::history` connection model in `kodecs-srt/src/connection/model.rs` records each
`Action::ReleaseData` by its first byte only, though every send writes eight copies of its
ordinal. A message-assembly bug that truncated or corrupted the rest would still pass every rule.
Fail the step unless the released payload is exactly eight bytes all equal to one ordinal, and
see the check fail on a truncating variant.

## Related

- [moq-dev/kodecs#309](https://github.com/moq-dev/kodecs/pull/309) - found by CodeRabbit review
