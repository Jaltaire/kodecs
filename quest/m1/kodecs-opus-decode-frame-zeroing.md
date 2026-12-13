# [S] Stop kodecs-opus decode zeroing its per-frame stack buffers

## Goal

`kodecs-opus` decoding stops zeroing per-frame stack buffers that it overwrites before
reading, while staying bit-exact with libopus 1.6.1.

## Plan

After [#268](https://github.com/moq-dev/kodecs/pull/268) moved the inverse MDCT's scratch
into the CELT decoder, `swole inspect` on the `opus` bench's
`decode[kodecs-opus/surround-5.1]` still spends 16.1M of 256.7M cycles (6.3%) in `memset`.
The decoder-only buffers behind it, each zeroed on every frame:

- `celt::Decoder::decode`'s `spectrum = [0.0f32; 2 * MAX_FRAME]` (7,680 bytes), and
  `synthesis`'s `freq` and `freq2` (3,840 bytes each), of which `bands::denormalise` writes
  `[..n]` and the IMDCT reads only that slice: keep them in the decoder beside `mdct_scratch`,
  still passing `[..n]`, proving each read element is written first.
- `Stream::decode`'s `transition_pcm` and `redundant_pcm` (`[0.0; MAX_5_MS_STEREO]`,
  1,920 bytes each, `safe/decoder.rs`), which only mode transitions and redundancy read:
  declare them only on those paths, as `decode_silk`'s short buffer is.

`bands::quant_all_bands`' per-band buffers, shared with the encoder, belong to
[the SIMD oracle quest](/quest/m1/kodecs-opus-simd-oracle.md). Confirm with `swole sim`
against the base on the `opus` bench; `kodecs-opus-harness` checks bit-exactness.

## Related

- [SIMD oracle](/quest/m1/kodecs-opus-simd-oracle.md) - hoists the shared per-band scratch
