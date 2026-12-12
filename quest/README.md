# kodecs questline

## Goal

Keep kodecs's crates correct, fast, and current with their upstream sources,
each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing, CI, or publishing, and fixes that cannot wait.
m1 holds the next work, including kodecs-h264's [decoder](/quest/m1/kodecs-h264/decoder/README.md)
and [encoder](/quest/m1/kodecs-h264/encoder/README.md),
and reusable crate extractions such as [kodecs-mpegts](/quest/m1/kodecs-mpegts/README.md).
m2 holds recurring audits, verification groundwork, and post-0.1.0 follow-ups.
Kodecs owns reusable crate changes and publishing; MoQ owns downstream adoption
in its [quest tree](https://github.com/moq-dev/moq/tree/main/quest).
