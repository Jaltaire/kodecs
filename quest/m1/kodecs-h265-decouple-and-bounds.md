# [S] Decouple kodecs-h265 from H.264 decode and add byte budgets

## Goal

Gate `kodecs-h264`'s `decode` and `encode` modules behind default Cargo
features so
`kodecs-h265` pulls only the syntax/bitstream primitives, and bound
`kodecs-h265`'s parsing with explicit `max_bytes` budgets, level-limit checks,
and an O(1)-per-byte trailing-bit scan.

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Gate `kodecs-h264` `decode` and `encode` behind default Cargo features
  (`default = ["decode", "encode"]`) so `kodecs-h265` depends on
  `kodecs-h264 = { default-features = false }` (rejected: extracting a new
  published `kodecs-bitstream` crate, which adds another version line and
  trusted-publisher setup; keeping the full dependency, which pulls all of
  H.264 decode/encode/asm unnecessarily).
- ✅ Allow a breaking 0.x API change in `kodecs-h265` to add explicit
  `max_bytes` byte budgets matching `kodecs-h264` (rejected: leaving unbounded
  `usize::MAX` parsing in place).

Settled (2026-12-10, `/quest-plan` scope audit):

- The 2026-12-10 scope audit narrowed this to `decode` alone because the
  encoder was being removed; the maintainer kept the encoder on 2026-12-12, so
  the 2026-12-07 `default = ["decode", "encode"]` decision above stands.

Implementation:

- Add `decode` and `encode` features (`default = ["decode", "encode"]`, with
  `encode` enabling `decode`, whose kernels and picture types it uses) to
  `kodecs-h264/Cargo.toml`, keeping `syntax` (including `BitReader`,
  `escape`/`unescape`/`unescape_prefix`, `split_annex_b`) always enabled. Gate
  `kodecs-h264/src/fuzz.rs`'s `crate::decode` re-export behind
  `#[cfg(feature = "decode")]`, and add `cargo check -p kodecs-h264 --no-default-features`
  (and `-p kodecs-h265`) to `just check` so CI catches syntax-only regressions
  that workspace feature unification would otherwise hide.
- Update `kodecs-h265/Cargo.toml` to depend on `kodecs-h264` with
  `default-features = false`.
- Replace `usize::MAX` in `kodecs-h265/src/nal.rs` and `kodecs-h265/src/bits.rs`
  with caller-supplied `max_bytes` budgets on `Nalu::next` / `Nalu::parse` /
  `Parser`, mirroring `kodecs-h264`.
- Update the in-workspace caller `kodecs-vaapi` (`kodecs-vaapi/Cargo.toml` and
  `kodecs-vaapi/src/decode/h265.rs`) in the same PR: pass a real byte budget
  into `Parser` creation/reset and enforce that budget before `kodecs-vaapi`'s
  own Annex B splitter starts scanning an access unit (note any follow-up bump
  for `moq-dev/moq`).
- Validate SPS dimensions against level limits (`max_luma_ps`) in addition to
  `MAX_DIMENSION`.
- Replace the bit-by-bit scan in `kodecs-h265/src/bits.rs`
  (`finish_with_extension_data`) with a reverse byte scan (`rposition` +
  `trailing_zeros`), check `slice.rs` header-bit overflow, and replace the
  per-slice temporary `Vec`s (`s0`, `s1`, max 16 elements) in
  `kodecs-h265/src/rps.rs` with stack arrays.
- Update `kodecs-h265` unit tests and `fuzz/fuzz_targets/h265.rs`, and add
  regression tests for oversized NALs, over-level SPSes, and long extension
  padding.

## Related

- [H.264 asm symbols](/quest/m0/kodecs-h264-asm-symbols.md) - duplicate-symbol issue that `kodecs-h265`'s dependency exposed
- [Extract kodecs-mpegts](/quest/m1/kodecs-mpegts/extract.md) - depends on workspace `kodecs-h265` and publishes `0.1.0` against published `kodecs-h265`
