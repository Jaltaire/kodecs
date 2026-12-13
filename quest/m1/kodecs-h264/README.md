# kodecs-h264 decodes H.264 with less latency than OpenH264 and ffmpeg

## Goal

`kodecs-h264` provides H.264 bitstream parsing and writing plus a low-latency
progressive High-profile decoder in Rust and assembly. The time from a frame's
last received byte to the decoded picture should be lower than OpenH264 can
manage, with single-core speed matching or beating ffmpeg. It is meant as the
software decoder for live media such as `moq-video`, replacing OpenH264 decode
there.

Decoder output matches the reference decoder bit for bit. Code is safe Rust
except the wrappers around SIMD and assembly kernels, whose memory contracts
are proven met at every call site. The parsers of untrusted bytes are proven
with Verus to bound work and allocation by the level limits: the stream's own
for frame and NAL unit size, and the largest level's for the rest. Decoder
speed and latency are tracked against OpenH264 and ffmpeg in Nightly and
benchmarked with matched numbers in performance PRs.

The parser's scope is what the 0.1 (cros-codecs-derived) parser took: frames
and fields (PAFF and MBAFF), 4:0:0 to 4:4:4, bit depths up to 14, SP and SI
slices, and streams over their level's DPB and side limits, so remuxers such as
`moq-mux` derive timestamps for them. Slice groups (FMO), data partitions B and C,
SVC, and MVC fail with an error. The decoder's scope is progressive 8-bit 4:2:0
up to High profile within its level; it fails every other stream with an error,
never a guess. Its Constrained Baseline software encoder, the native encoder
behind rust2's web types, has the P frames and rate control they need. Out of scope:
hardware encoders and decoders, Kani proofs, and a
proof that the output matches the H.264 spec (conformance streams test it far
more cheaply).

## Plan

Decided 2026-12-01 (maintainer, /quest-run,
https://github.com/moq-dev/kodecs/pull/2#issuecomment-7299795639): ✅ these plans, first drafted for a
standalone `k264` repository in https://github.com/moq-dev/kodecs/pull/2, live
here as quests for the `kodecs-h264` crate, on kodecs's own setup (dev shell,
`just ci`, merge queue, publishing); #2's setup half is dropped (rejected:
closing #2 without keeping the plans; leaving it a draft).

Decided 2026-12-01 (maintainer, /quest-run,
https://github.com/moq-dev/moq/pull/10054#issuecomment-7297615254): ✅ every
kodecs crate is named `kodecs-<codec>`, so `k264` is `kodecs-h264`.

Decided 2026-12-01 (maintainer, /quest-run,
https://github.com/moq-dev/kodecs/pull/18#issuecomment-7318376735): ✅ FMO (slice
groups) is out of scope, so the conformance set drops FM1_BT_B, FM1_FT_E, and
FM2_SVA_C (rejected: keep it in scope). No live encoder emits slice groups
(Constrained Baseline forbids them), FFmpeg and OpenH264 decode none of them, and
they would add map-unit machinery to the parsers and decoder.

What changed since #2 planned a standalone repository:

- The first release, `kodecs-h264` 0.1.0, shipped the BSD-3-Clause parsers
  derived from the cros-codecs code in `moq-vaapi`. Those parsers served as
  the differential oracle for the clean parsers that now make up the API.
  [Crate rename](https://github.com/moq-dev/kodecs/pull/15) ·
  [Parser replacement](https://github.com/moq-dev/kodecs/pull/90)
- The repository is public moq-dev/kodecs, so the Name and Home decisions
  below are settled history.

Decided 2026-12-01 (maintainer, delegated to /quest-run,
https://github.com/moq-dev/kodecs/pull/16#issuecomment-7300465097): ✅ rewrite the
parameter-set, slice-header, and bit-level parsers and writer clean,
differentially fuzzed against the cros-codecs-derived ones until they replace
them, then delete the derived code and relicense kodecs-h264 MIT OR
Apache-2.0 (rejected: keep BSD-3-Clause; split the derived parser into its
own BSD crate). The derived code is only the header layer; the decoder's
macroblock layer is new either way, parsers shaped for Verus from the start
beat retrofitting proofs onto 3k lines of builder-style code, and it keeps the
2026-11-28 clean-room and license decisions.
The [clean parsers](/kodecs-h264/src/syntax) and their writer are kodecs-h264's API,
MIT OR Apache-2.0, with the derived code deleted.
moq-dev/moq's moq-mux and moq-video use them through kodecs-h264 0.3 and
kodecs-vaapi 0.3 since https://github.com/moq-dev/moq/pull/10499.

Decided 2026-12-03 (maintainer, /quest-run,
https://github.com/moq-dev/kodecs/pull/118#issuecomment-7395906375): ✅ extend
kodecs-h264's parser to everything the 0.1 parser parsed, interlaced slice
headers and their picture order count syntax included, so moq-mux keeps deriving
H.264 timestamps for those streams; the decoder's scope stays progressive 8-bit
4:2:0, and VA-API H.264 decode still refuses interlaced (rejected: accepting
the narrower scope, which drops MPEG-TS timestamps for interlaced streams
without a PES PTS; keeping a slice-header parser in moq-mux). This supersedes
the scope line of the 2026-12-01 rewrite, which held the parser to the
decoder's scope.

Decided 2026-12-04 (maintainer, /quest-run,
https://github.com/moq-dev/kodecs/pull/118#issuecomment-7397743919): ✅ one
full-syntax `Parser` with no scope mode, which stores every parameter set it
parses so its NAL budget follows the stream; `Unit::Slice` carries the
`Arc<Sps>` and `Arc<Pps>` it parsed against, and `Unit::Sps`/`Unit::Pps`
their `Arc`s, with read-only `sps(id)`/`pps(id)` for inspection; a decoder
checks `Sps::check_decoder_scope` on each slice's SPS, cached by `Arc` pointer
(rejected: `Parser::forget_sps(id)`; a `Scope` enum or check function in
`Parser::new`; two parser types; a decoder keeping refused SPSs out of the
parser, which left a stale budget).

Rules for the crate's new code, carried from #2's agent instructions:

- Clean room: work from the ITU-T H.264 spec, papers, and permissively
  licensed code such as OpenH264 and edge264, keeping any copied code's
  notice. The new parsers and writer are written clean, never copied from the
  cros-codecs-derived code they replace. Don't read or copy x264, ffmpeg, or other copyleft
  codec source while writing kodecs-h264 code; benchmarking against them is
  fine.
- `unsafe` lives only in the wrappers around SIMD and assembly kernels. Each
  wrapper states the memory contract its kernel relies on (pointers, strides,
  block size), and each kernel has a scalar Rust twin that tests compare it
  against.
- Decoder output matches the reference bit for bit. A stream outside the
  supported scope gets an error, never a guess.

Decided 2026-11-28 (maintainer, the first `/quest-plan`, draft PR
[#1](https://github.com/kixelated/k264/pull/1)); Name and Home are
superseded above, and License holds again once the derived code is gone:

- Name: ✅ `k264`, free on crates.io (rejected: `veri264`, `proof264`,
  `safe264`, `avouch`, `hexproof`, `provenal`, `nalibi`).
- Home: ✅ `kixelated`, private (rejected: `moq-dev`, which brings its
  merge-queue standards on day one; `kixel-ai`, which holds work a live-media
  platform would not use; public, before there is anything to try). Transfer
  to `moq-dev` once moq-video wants it; GitHub keeps redirects.
- License: ✅ MIT OR Apache-2.0, matching moq so moq-video can depend on it
  (rejected: BSD-2-Clause throughout).

Decided 2026-11-28 (maintainer, the second `/quest-plan`), replacing the rest of
#1's plan:

- Scope: ✅ a decoder and an encoder, decoder first (rejected: decoder only, as
  #1 planned; encoder first). The decoder is the oracle the encoder's output is
  checked against, and its kernels (motion compensation, transforms, deblocking)
  are half the encoder's.
- Starting code: ✅ clean-room Rust with new kernels, studying OpenH264
  (BSD-2) and [edge264](https://github.com/tvlabs/edge264) (BSD-3) for spec edge
  cases and layout (rejected: porting OpenH264's C++, which brings the
  pointer-heavy shared state and SSE2-era kernels kodecs-h264 means to beat; reusing
  OpenH264's assembly, which brings NASM and its calling convention for kernels
  to be rewritten for AVX2, AVX-512, and the 8x8 transform anyway; porting
  edge264, which ties kodecs-h264 to C vector extensions). x264, ffmpeg, and
  [Kyber](https://gitlab.com/kyber) (VideoLAN's low-latency stack: AGPL, and its
  software path is stock x264 `ultrafast` + `zerolatency`) are copyleft:
  benchmark against them, never read their source while writing kodecs-h264's.
- Kernels: ✅ hot kernels in assembly as `#[unsafe(naked)]` functions
  (`naked_asm!`), glue in `core::arch` intrinsics,
  chosen once at startup by CPU features (x86-64 AVX2 and AVX-512, arm64 NEON,
  dotprod, and SVE2), each with a scalar Rust twin (rejected: NASM with
  `x86inc.asm`, which adds a build-time tool and a `build.rs`; intrinsics only,
  which loses where LLVM spills registers: CABAC, 6-tap interpolation,
  deblocking, SATD). The spike measured `global_asm!` 6 to 16% faster than
  intrinsics on luma 6-tap interpolation (verdict in the
  [decoder epic's](/quest/m1/kodecs-h264/decoder/README.md) Plan).
  Never `global_asm!`: its unmangled `.globl`
  names collide when a binary links two major versions
  ([#214](https://github.com/moq-dev/kodecs/issues/214)), while Rust mangles
  naked functions per crate version, and `just test` fails on an unmangled
  global text symbol.
- Verification: ✅ Verus where untrusted input has leverage: NAL,
  parameter-set, and slice-header parsing, reference picture management, and
  the memory contract at every kernel call site. The hot
  paths (CABAC, SIMD, motion search, mode decision) are checked by bit-exact
  conformance, differential fuzzing, and sanitizers instead (rejected: Verus
  over the whole decoder, as #1 planned, a proof cost that fights every
  optimization; no proofs, which leaves the parsers where H.264 CVEs live
  unproven).
- Encoder priority: ✅ real-time and low latency first, then offline
  compression (rejected: offline High profile first, which delays a usable
  live encoder until lookahead, B-frames, and mb-tree land; live only). The
  maintainer: real-time latency is the difference maker, especially for
  encoding.
- Benchmarks: ✅ report speed, latency, and compression against OpenH264,
  x264, and ffmpeg, failing only on kodecs-h264's regression against its own last run
  (rejected: a parity gate against OpenH264, which would fail every early run).
- Milestones: ✅ unparked; the harness and spike start now (rejected: parked
  until picked up, as #1 had them).

Decided 2026-12-10 (maintainer, `/quest-plan`,
[moq-dev/kodecs#231](https://github.com/moq-dev/kodecs/pull/231)): ✅ track
speed, latency, and compression against OpenH264, x264, and ffmpeg in Nightly
and benchmark performance-affecting changes in their PRs, superseding the
"on every change" wording above (rejected: requiring competitor benchmarks on
every H.264 change).

Decided 2026-12-10 (maintainer, `/quest-plan` scope audit), superseding the
2026-11-28 Scope, Verification (Kani), Encoder priority, and x264/compression
benchmark decisions above and the earlier 2026-12-10 `#231` benchmark line:

- ✅ Scope: keep H.264 bitstream syntax, the High-profile decoder, and decoder
  speed optimizations ([decoder/speed.md](/quest/m1/kodecs-h264/decoder/speed.md));
  drop the software encoder (rejected: syntax-only; freezing the decoder
  without speed work; keeping the real-time or offline encoder). The
  encoder half is reversed below.
- ✅ Verification: drop Kani and keep
  Verus frozen on the existing verified surface (parsers, reference picture
  management, and kernel call contracts) (rejected: keeping Kani; dropping
  Verus).
- ✅ Benchmarks: track decoder speed and latency against OpenH264 and ffmpeg
  only (dropping x264 and compression/BD-rate tracking).

Decided 2026-12-12 (maintainer), superseding the 2026-12-10 Scope line's
encoder drop: ✅ keep the Constrained Baseline encoder as the native encoder
behind rust2's web types, and add P frames and rate control (rejected:
deleting it). Keep with it its `kodecs-h264-harness` encode modules and
`kodecs-h264-reference`'s x264, OpenH264-encoder, and libvmaf lineup, which
`just compression` reports on demand, reversing the Benchmarks line's x264 and
compression drop for the encoder alone; Nightly still tracks decoder speed and
latency only, leaving the encoder's speed and quality ungated
([#150](https://github.com/moq-dev/kodecs/issues/150), not planned). The
real-time roadmap's sub-frame output, intra refresh, screen-content tools,
multithreading, High profile encoding, and offline compression stay dropped.

The spike proved the approach. The harness (`kodecs-h264-harness`, with
OpenH264 and FFmpeg in `kodecs-h264-reference`) built the tests, and the clean parsers and writer are kodecs-h264's API.
What remains is [the decoder](/quest/m1/kodecs-h264/decoder/README.md) (m1). Verus stays frozen on the existing verified surface.
