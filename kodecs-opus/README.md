# kodecs-opus

Opus in safe Rust, ported from scalar [libopus](https://github.com/xiph/opus) 1.6.1.
`Decoder` handles mono, stereo, and multistream audio through `Mapping`, and `Encoder`
encodes mono and stereo. Both take float PCM (`decode_float`, `encode_float`) and 16-bit PCM
(`decode`, `encode`), as libopus's float and integer APIs do: a 16-bit decode soft clips
before it converts, and a 16-bit encode codes at 16 bits of input resolution. The `packet`
helpers read frame sizes and duration without decoding. It builds without a C toolchain, as when cross-compiling
[moq-audio](https://crates.io/crates/moq-audio)'s language bindings.

Every codec module forbids `unsafe`. The hottest loops (SILK's delayed-decision quantizer and
LPC analysis filter, and the pitch correlation and PVQ search) are written so LLVM can
vectorize them, and on x86-64 CPUs with AVX2 the same safe code runs a second time compiled
for AVX2, which takes the crate's one `unsafe` call. Integer arithmetic and Rust's unfused,
unreordered floating point give the same result at any width, so both builds match scalar
libopus bit for bit. `scalar` runs a closure with the AVX2 builds off on its thread.

The port covers libopus's non-ML core: the 1.5 and 1.6 neural features (DRED, Deep PLC,
OSCE, and bandwidth extension) stay out. The encoder runs at libopus's default complexity
with variable bitrate, as `Encoder`'s settings expose.

[`kodecs-opus-harness`](../kodecs-opus-harness) checks decoding and encoding against scalar
C libopus 1.6.1, including RFC 8251's vectors, packet loss, and differential fuzzing, in two
tiers. The scalar tier (`scalar`) is checked bit for bit, as is the AVX2 tier while its kernels
compute what the scalar ones do. A SIMD kernel that fuses multiply-adds or reorders sums moves
the AVX2 tier to the harness's close checks instead: exact final ranges, decodes within 120 dB
SNR of C's (15 dB where packets were concealed), and encodes C decodes, at its bitrate and
close to its output, bounds C libopus's own SIMD build meets with margin.

The `internals` feature, which no semver promise covers, names each kernel with fixed input for
the `kernels` swole benchmark, on the baseline and with AVX2 where it dispatches.

The encoder departs from 1.6.1 in two places, both worth proposing upstream. When a stereo
packet coding several frames (over 20 ms in hybrid, over 60 ms in SILK) starts the delayed
switch to mono, 1.6.1 forces mono for the rest of the encoder's life, even across a reset,
so a bitrate that drops and recovers never codes stereo again. kodecs-opus lets later packets
choose their channels again, as libopus 1.3.1 did and
[xiph/opus#525](https://github.com/xiph/opus/pull/525) proposes upstream. Its packets match
1.6.1's up to the latch and may differ after it, mostly in channels, though 1.6.1 also stops
measuring stereo width, which can change its mode choice.

And 1.6.1 folds each active frame's mean energy into a decaying peak that detects activity for
DTX and SILK's voice activity, so one frame whose energy is not finite (infinite samples, or
finite ones whose squares overflow, such as `f32::MAX`) leaves the peak infinite, and every
later frame that analysis does not already call active counts as inactive until a reset: quiet
input then goes to DTX for good. kodecs-opus leaves such frames out of the peak. Streams match
1.6.1's until a non-finite frame and may differ after it, except CELT-only streams without
DTX, where the peak decides nothing.

## Upstream

The port moves only with a libopus release, since the harness checks it against one. On
2026-12-04, 1.6.1 was still the latest release, with about 120 commits on `main` after
[`v1.6.1`](https://github.com/xiph/opus/releases/tag/v1.6.1) and no published advisories
in xiph/opus. Most of those commits are to DRED, OSCE, QEXT, or platform kernels, which
this port leaves out. About fifteen touch the float core it ports (`celt_sin`, SILK PLC
and stereo, PLC decay, frame size checks, DTX mode switching), and are ported with the
next release.
