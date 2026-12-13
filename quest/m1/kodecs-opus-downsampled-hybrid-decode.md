# [S] Close kodecs-opus's downsampled hybrid decode gap

## Goal

`kodecs-opus` decoding hybrid streams below 48 kHz costs no more over scalar C libopus 1.6.1
than decoding them at 48 kHz does, while staying bit-exact.

## Plan

[#277](https://github.com/moq-dev/kodecs/pull/277)'s downsampled decode benchmarks show
the gap over `libopus-1.6.1` widening as the output rate falls on hybrid streams alone
(`swole sim`, instructions per `decode[<implementation>/hybrid-fb...]` call):

| output | kodecs-opus | libopus-1.6.1 | gap |
|---|---|---|---|
| 48 kHz | 67.7M | 61.3M | +10.5% |
| 24 kHz | 62.6M | 55.3M | +13.4% |
| 16 kHz | 51.5M | 44.8M | +14.9% |
| 8 kHz | 61.1M | 48.6M | +25.6% |

CELT-only `celt-fb-stereo` stays within +12% to +15% at every rate, so the extra cost sits in
the SILK side's output resampling (or hybrid's CELT decimation) at low rates. Find it with
`swole inspect 'decode[kodecs-opus/hybrid-fb/8k]'` against the `libopus-1.6.1` case, fix it,
and confirm with `swole sim <base>`; `kodecs-opus-harness`'s decode suites check
bit-exactness at every rate.

## Waiting

- Maintainer: moq-audio opens its decoders at 48 kHz, so only a caller decoding below 48 kHz benefits; is the gap worth closing now?
  - Keep it (Recommended) - kodecs-opus is published for any caller, and 8 to 24 kHz output is a documented, tested mode whose gap is 2.5 times the 48 kHz one
  - Drop it - no known caller decodes below 48 kHz yet, so the work pays off for no one today

## Related

- [SIMD oracle](/quest/m1/kodecs-opus-simd-oracle.md) - adds a `resampler` microbenchmark
