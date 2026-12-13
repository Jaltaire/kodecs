# Fuzzing kodecs-opus against C libopus

Coverage-guided differential fuzzing of kodecs-opus against C libopus 1.6.1, the release it
ports. Two targets:

- `opus_decode`: hostile packets, losses, resets, and gain changes decode through both; any
  difference in a result, a sample's bits, or a final range is a finding. Packets come from
  the network, so the decoder is the side that faces hostile input.
- `opus_encode`: synthetic or raw PCM at every rate, mono and stereo, at every frame duration
  and invalid ones, into buffers large and tiny, with bitrate, signal, DTX, and reset changes
  mid-stream, encodes through both; any difference in a result, a packet byte, a final range,
  or a getter is a finding, as is a packet the decoders fail on or decode differently.

kodecs-opus runs as the CPU allows, so on x86-64 both targets reach its AVX2 kernels, which
match the scalar C build bit for bit.

```bash
nix develop --command just fuzz opus_decode
nix develop --command just fuzz opus_encode
```

`just fuzz` runs `just fetch` first, for the C libopus sources the harness builds.
Extra arguments pass through to libFuzzer, so `just fuzz opus_decode -- -max_total_time=300`
bounds a run, and `just fuzz --minimize opus_decode` shrinks the corpus instead. The Fuzz
workflow runs `opus_decode` nightly for five minutes and `opus_encode`, at about 20 inputs a second,
for 25, both on x86_64 so kodecs-opus's AVX2 kernels run.

## How it fits together

The target bodies are kodecs-opus-harness's `fuzz::decode` and `fuzz::encode`
(`src/fuzz.rs`), so `just test` replays them on the pinned stable toolchain. Their docs give
each input format: a header picking the layout, rate, and gain (decode) or the encoder's
settings (encode), then op records. `just fuzz` regenerates `seeds/` from `fuzz::seeds()`
before each run: the harness's reference streams and their settings, framed as each target
reads them.

The encoder never feeds non-finite frame energy, nor lets 1.6.1 latch mono, the two
divergences from 1.6.1 kodecs-opus keeps on purpose (`tests/encode_energy_latch.rs` and
`tests/encode_mono_latch.rs`).

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::tests::regressions` replays as part of the normal test suite.
