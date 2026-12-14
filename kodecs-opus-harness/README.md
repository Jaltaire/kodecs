# kodecs-opus-harness

Checks Opus implementations against C libopus, bit for bit or within SIMD's rounding. This
harness is unpublished.

Every implementation sits behind one `Decode` and `Encode` trait pair: kodecs-opus and C
libopus 1.6.1, without SIMD and with it. [CANDIDATES.md](CANDIDATES.md) records the comparison that led to
the safe Rust port.

## What it checks

Each differential suite runs kodecs-opus twice, as the CPU allows (`kodecs-opus`, with AVX2
kernels on x86-64 CPUs that have it) and with every kernel on the target's baseline
(`kodecs-opus-scalar`, through `kodecs_opus::scalar`), and checks both against scalar C
libopus 1.6.1 by each one's `Oracle`, a tier of two:

- `Exact`: bit for bit, final ranges (`OPUS_GET_FINAL_RANGE`) included. The scalar tier is
  exact by construction, and the AVX2 tier is exact while its kernels compute what the scalar
  ones do; `Implementation::EXACT` lists the exact ones, which every suite checks.
- `Close` allows for SIMD rounding when kernels fuse multiply-adds or reorder sums. Decodes
  of the test streams and RFC 8251 vectors must reach 120 dB SNR against C's output. When
  concealing losses after decoding earlier packets, the minimum drops to 15 dB because
  rounded correlations can change the pitch search's choice. C libopus must decode every
  encoded packet with the encoder's final range. Against each reference build, the total
  size must be within 1% and the decoded output must reach at least 25 dB SNR.

`tests/decode.rs`, `tests/vectors.rs`, and `tests/encode.rs` run on `Implementation::CHECKED`,
including C libopus with SIMD where available. That build reaches at least 132 dB decoding,
20 dB concealing, and 32 dB comparing its decoded encodes against the reference's. The other
suites check errors, controls, latches, and random packets on the exact tiers alone.

A kernel that rounds differently moves `kodecs-opus` from `EXACT` to `Close`, where these
suites keep checking it, while `kodecs-opus-scalar` stays exact.

`just test` runs:

- `tests/decode.rs` checks mono and stereo streams plus 5.1 and 7.1 streams that only C
  libopus encodes here. The cases cover SILK, hybrid, CELT, DTX, and packets of 2.5, 10,
  20, 40, and 60 ms. Each implementation's oracle compares samples at every output rate,
  through isolated, burst, long, and leading losses, across a reset, and with negative,
  positive, and extreme output gains. On the clean stream each packet's final range must
  match the encoder's.
- `tests/decode_edges.rs`: invalid rates, mappings, buffers, and packets fail alike;
  concealment past 120 ms matches; every self-delimited framing of a multistream packet's
  first stream parses alike; and truncated, corrupted, duration-mismatched, and random 5.1 and
  7.1 packets decode alike, silent channels included, at 8, 16, and 48 kHz.
- `tests/pcm16.rs` checks the 16-bit entry points on the exact tiers: decodes of every stream,
  RFC 8251 vector, and a square wave the codec rings past full scale match
  `opus_multistream_decode` sample for sample, soft clip included, through losses and resets
  and when float and 16-bit decodes alternate; encodes match `opus_encode` packet for packet,
  including quiet input, where its 16 bits of resolution change the packets.
- `tests/encode.rs` checks moq-audio's mono and stereo settings. The exact implementations
  must produce the same packets and final ranges as scalar C libopus 1.6.1. The others
  must meet the `Close` bounds above.
- `tests/encode_controls.rs`: bitrate, signal, and DTX changes mid-stream, invalid bitrates
  among them, code the same packets with the same `OPUS_GET_BITRATE`, `OPUS_GET_IN_DTX`, and
  `OPUS_GET_LOOKAHEAD`; pure tones, impulses, noise, a DC offset, and hard-panned and
  phase-inverted stereo encode and decode alike; and invalid rates, channel counts, bitrates,
  frame sizes, and packet buffers fail alike.
- `tests/encode_mono_latch.rs`: one of kodecs-opus's two intentional encoder divergences:
  unlike kodecs-opus, 1.6.1 latches stereo to mono for good after a multi-frame packet starts
  the delayed switch, so a stereo stream whose bitrate drops and recovers matches 1.6.1 until
  the recovery, then codes stereo where 1.6.1 stays mono.
- `tests/encode_energy_latch.rs`: the other: one frame of non-finite energy (infinite samples,
  or `f32::MAX`) latches 1.6.1's activity detection to inactive until a reset, so quiet input
  goes to DTX for good, where kodecs-opus keeps its DTX pattern. Such frames still match 1.6.1
  in CELT-only streams without DTX, and negative zero and subnormal input match in every mode.
- `tests/encode_random.rs`: random rates, channels, frame durations, bitrates, tunings, packet
  buffers, gains, and resets encode into the same packets as C libopus 1.6.1, or fail alike,
  with 1.6.1's mono latch undone before each packet.
- `tests/vectors.rs`: every checked implementation passes RFC 8251's test vectors under
  `opus_compare`, mono and stereo, decodes them as C libopus 1.6.1 does by its oracle, and matches the final range each `.bit`
  file records for every packet, as `opus_demo` checks.
- `libopus::packet_tests`: public packet helpers match libopus 1.6.1 on frame sizes and duration.
- `tests/random.rs`: random packets and losses decode alike in both, at every output rate and
  with mono or stereo output.
- `fuzz::tests`: the committed fuzz regressions and seeds of both fuzz targets, `opus_decode`
  and `opus_encode`, replay alike in both, by kodecs-opus's oracle.

The streams are generated speech and music (`src/stream.rs`), encoded by C libopus 1.6.1, so
the tests need no recorded audio.

## The rest

```bash
cargo run --release -p kodecs-opus-harness --example report  # every implementation against its C release
cargo bench -p kodecs-opus-harness --bench opus              # swole benchmarks, decode and encode
just fuzz opus_decode                                        # kodecs-opus's decoder against C 1.6.1
just fuzz opus_encode                                        # kodecs-opus's encoder against C 1.6.1
```

The benchmarks are swole `#[bench]` targets, one case per implementation and stream, each a
whole stream per call: every mode, mono and stereo, DTX, `Signal::Auto`, and 2.5 to 60 ms
frames, decoded clean, through burst losses, and resampled to 8, 16, and 24 kHz; `swole sim`
counts their instructions. `libopus-1.6.1` is the scalar reference kodecs-opus matches;
`libopus-1.6.1-simd` is the same release as it ships, the bar for kodecs-opus's speed. Each of
kodecs-opus's kernels alone, on the baseline and with AVX2 where it dispatches, is
`kodecs-opus`'s own `kernels` bench (`just bench -- -p kodecs-opus --bench kernels`).

## C libopus

`build.rs` builds C libopus 1.6.1 and its `opus_compare` from the official tarball with the
`cc` crate, the same way on every OS: without SIMD or runtime CPU detection, as kodecs-opus's
scalar port runs, and without floating-point contraction, which Rust never does. It builds
1.6.1 a second time as plain `./configure` does, with SIMD intrinsics (x86-64's SSE4.1 and
AVX2 chosen at runtime, AArch64's NEON) and the compiler's own contraction, on x86-64 and on
AArch64 Linux, Apple platforms, and Windows with MSVC; other targets build and check only the
scalar library. The harness loads each shared library at runtime, so every build shares one
process.

The tarballs and RFC 8251's vectors are pinned by SHA-256 in [`/inputs.txt`](../inputs.txt).
`just fetch` unpacks them into
`${XDG_CACHE_HOME:-~/.cache}/kodecs` (`just check`, `just test`, and `just fuzz` fetch the inputs they need first); run it before a bare `cargo` command. Without them the
build or the tests fail.
