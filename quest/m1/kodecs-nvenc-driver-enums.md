# [S] Read driver-written NVENC enums as integers

## Goal

No NVENC value the driver writes can be an invalid Rust enum.
[moq-dev/kodecs#257](https://github.com/moq-dev/kodecs/pull/257) made
`NVENCSTATUS` and the three enums with no zero variant integer newtypes, but
others the driver fills are still Rust enums: `NV_ENC_LOCK_BITSTREAM.pictureType`
(`NV_ENC_PIC_TYPE`, read by `Bitstream::lock`), and every enum field of the
`NV_ENC_CONFIG` that `Encoder::get_preset_config` returns, such as
`NV_ENC_PARAMS_RC_MODE`. A driver newer than the vendored headers can return a
value they do not list, which is undefined behavior to read.

## Plan

- Extend the `--newtype-enum` selection in
  `kodecs-nvenc/src/sys/linux_sys/bindgen.sh` per the decision below, apply
  only the semantic delta to the vendored `nvEncodeAPI.rs` as #257 did, and
  update `safe` call sites, MIGRATE.md, and the CHANGELOG.
- Test with a scripted driver (`safe/mock.rs`) that returns an unlisted
  picture type and preset value.

## Waiting

- Maintainer: Which NVENC enums should become integer newtypes?
  - Every NVENC enum (Recommended) - one rule, nothing left to audit when the SDK or the driver adds fields, at the cost of `use`-importable variants for every enum
  - Only enums in structs the driver writes - keeps importable variants for input-only enums, but each SDK bump needs an audit of which structs the driver fills

## Hosts

- linux - bindgen regeneration and layout tests target Linux
