# Fuzzing kodecs-pipewire

Coverage-guided fuzzing of the SPA POD frames a PipeWire daemon hands a client, such as
the format and buffer parameters a stream negotiates (`spa_pod`).

Run from the workspace root.

```bash
nix develop --command just fuzz spa_pod
```

Extra arguments pass through to libFuzzer, so `just fuzz spa_pod -- -max_total_time=300`
bounds a run, and `just fuzz --minimize spa_pod` shrinks the corpus instead. The Fuzz
workflow runs it nightly for five minutes, resumes from the previous run's minimized
corpus, and uploads failure inputs as workflow artifacts.

## How it fits together

The target body is not in `fuzz_targets/`; it is in kodecs-pipewire's `fuzz` module
(`src/fuzz.rs`), so `just test` replays it on the pinned stable toolchain. The shim also
registers the counting allocator its body measures with.

`just fuzz` regenerates `seeds/` from `kodecs_pipewire::fuzz::seeds()` before each run,
then passes `corpus/<target>/` first (libFuzzer writes what it discovers to the first
directory) and `seeds/<target>/` second, so the generated seeds stay read-only. The seeds
are frames the crate's own serializer writes: every leaf type at every padding length,
arrays and choices of every element type, an object holding all of them, and the video
and audio formats PipeWire negotiates.

The first input byte's low three bits offset a second copy of the input from an
eight-byte boundary; the rest is a stream of frames, decoded one after another until one
fails.

## What the target asserts

For each frame, through the owned `PodDeserializer` and the borrowed `Pod` view the
format parsers read:

- Decoding the misaligned copy gives the same result, and `Pod::from_bytes` refuses to
  borrow it.
- A decoded frame spans a multiple of eight bytes, which `Pod::from_bytes` and
  `Pod::from_raw` borrow whole.
- The decoded value serializes, no larger than its frame, and decodes back to the same
  encoding.
- The view reads a decoded object's header, property headers, and values identically, and
  `fixed_value` reads a fixed choice as its default and anything else whole.
- Neither decoder holds more than a fixed multiple of the frame's size in heap, so no
  length or count in the input reserves memory it does not back.
- `parse_format`, `VideoInfoRaw::parse`, and `AudioInfoRaw::parse` do not panic.

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
