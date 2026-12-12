# [M] Rate control to a target bitrate

## Goal

`kodecs-h264`'s `Encoder` holds a target bitrate set at construction, in the
two modes WebCodecs' `VideoEncoderConfig.bitrateMode` names: variable, which
holds the average, and constant, which also holds a rate buffer. Fixed QP
stays, as WebCodecs' `quantizer` mode. rust2's native `VideoEncoder` then
accepts a config with a bitrate instead of reporting it `NotSupported`.

## Plan

- API: `encode::Config`'s `qp` becomes `rate: Rate`, with
  `Rate::Quantizer(u8)` (QP 26 by default, as now),
  `Rate::Variable { bitrate: NonZeroU32 }`, and
  `Rate::Constant { bitrate: NonZeroU32 }`, bitrates in bits per second; a
  breaking 0.x change noted in `MIGRATE.md`. The rate is fixed for the
  encoder's life: a caller that changes it makes a new encoder, as a
  WebCodecs `configure` does.
- Frame-level QP: predict each frame's bits from its SATD complexity and a
  per-frame-type (IDR, P) model updated from the bits each coded frame
  actually took, and pick the QP that meets the frame's budget. Variable
  spreads the target over a one-second window, letting frames vary within
  it. Constant also keeps a leaky-bucket buffer of one second at the target
  rate and raises the QP so no frame overflows it, short of QP 51. No frame
  is ever dropped, because the caller counts one output per input.
- Requested key frames get a larger budget from the same window, so a key
  frame dips quality less than a fixed QP spike would.
- Level: pick the SPS level so the target bitrate fits `MaxBR` and the
  one-second buffer fits `MaxCPB` (Table A-1), since no HRD parameters are
  signaled and a decoder assumes the level's CPB, failing `Encoder::new`
  with `Level` past every level.
- Harness: `kodecs-h264-harness`'s `Rate::Bitrate` promises a one-frame
  buffer, which neither mode offers, so its `kodecs` adapter keeps refusing
  it and `just compression` compares kodecs-h264 at fixed QP only.
- Checks: a `kodecs-h264` test runs both modes over still, panning, and
  noise clips and asserts the constant mode's buffer never overflows at QP
  below 51, and a `kodecs-h264-reference` test reports each mode's achieved
  bitrate against its target on the camera and screen sources, without a
  threshold.

## Required

- [P frames](/quest/m1/kodecs-h264/encoder/p-frames.md) - the rate model covers IDR and P frames, which an I-only model would have to redo

## Closes

- [#241](https://github.com/moq-dev/kodecs/issues/241)
