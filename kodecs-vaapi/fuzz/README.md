# Fuzzing kodecs-vaapi

Coverage-guided fuzzing of the H.264 (`vaapi_h264`) and H.265 (`vaapi_h265`) decoders:
parameter sets, slice headers, picture order counts, reference marking and picture sets,
the DPB, and the picture and slice parameters a hostile stream drives, all on the fake
driver in `src/mock.rs`, so no GPU or libva is needed.

Run from the workspace root.

```bash
nix develop --command just fuzz vaapi_h264
nix develop --command just fuzz vaapi_h265
```

Extra arguments pass through to libFuzzer, so `just fuzz vaapi_h264 -- -max_total_time=300`
bounds a run, and `just fuzz --minimize vaapi_h264` shrinks the corpus instead.

## How it fits together

The target bodies are not in `fuzz_targets/`; they are in kodecs-vaapi's `fuzz` module
(`src/fuzz.rs`), so `just test` replays them on the pinned stable toolchain.

`just fuzz` regenerates `seeds/` from `kodecs_vaapi::fuzz::seeds()` before each run: the
streams in kodecs-h264's and kodecs-h265's `tests/data` that the decoders take, each in a
few modes. It passes `corpus/<target>/` first (libFuzzer writes what it discovers to the
first directory) and `seeds/<target>/` second, so the generated seeds stay read-only.

The first input byte picks the mode: bits 0-1 how the stream is cut into access units (0
whole, 2 one per NAL unit, otherwise one per picture), bits 2-3 how pictures come out
(downloaded through `vaDeriveImage`, through `vaCreateImage` and `vaGetImage`, exported as
DRM PRIME descriptors, or exported and then downloaded), and bits 4-7 how many exported
frames the caller keeps holding. The rest is the Annex B stream.

## What the targets assert

Nothing panics or overflows. The fake driver checks every call the decoder makes: each
config, context, surface, buffer, and image named is one it made and has not destroyed; a
config outlives its contexts and a context its buffers; a picture is decoded into a synced
surface no exported frame holds, of its context's size; its picture parameters name that
surface and the context's size, and every reference they name holds a synced, decoded
picture of the same size; every slice's references are among them; each slice parameter
buffer is followed by data it fits in; an image is unmapped before it is destroyed; and
nothing is left alive when the display terminates.

The body checks what comes out: each picture's size and NV12 length, that its timestamp is
one already fed and that no picture comes out twice, that a download of an export is the
same picture, that a second flush returns nothing, and, after every decode call,
failed ones included, that the surfaces alive are no more than the DPB, the pool's free surfaces, and
the frames held need.

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::test::regressions` replays as part of the normal test suite.
