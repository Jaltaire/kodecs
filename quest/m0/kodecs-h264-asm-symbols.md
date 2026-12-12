# [S] Let two kodecs-h264 major versions link into one binary

## Goal

A binary that pulls two semver-incompatible `kodecs-h264` versions links, as
Cargo allows. Today `moq-video` 0.22 with `vaapi` resolves `kodecs-vaapi` 0.3.4
(`kodecs-h264 ^0.3.3`) beside `kodecs-h265` 0.2.6+ (`kodecs-h264 ^0.4`) and
fails with duplicate symbols. Non-goals: yanking `kodecs-h265` 0.2.6/0.2.7 or
changing its version line.

## Plan

Root cause: `kodecs-h264/src/decode/mc/kernels.rs` defines its three AVX2
half-sample kernels in `global_asm!` under unmangled `.globl` names
(`kodecs_h264_h16_avx2`, `kodecs_h264_v16_avx2`, `kodecs_h264_hv16_avx2`) and
binds them with `#[link_name]`. Every copy of the crate exports the same
symbols. `kodecs-h265`'s bump to `kodecs-h264` 0.4 was semver-correct (it
re-exports no `kodecs-h264` type); it only exposed the collision.

Settled (2026-12-07, `/quest-import` of
[#214](https://github.com/moq-dev/kodecs/issues/214)):

- ✅ Fix the symbols in `kodecs-h264` and ship them as 0.4.2 (rejected: yanking
  `kodecs-h265` 0.2.6/0.2.7 as a stopgap, and closing in favor of
  `kodecs-vaapi` 0.4, both of which leave the next major to collide again).

Implementation:

- Turn each kernel into an `#[unsafe(naked)] unsafe extern "sysv64" fn` whose
  body is the existing assembly (`core::arch::naked_asm!`). The assembler
  macros (`CONSTANTS`, `TAP6`, `STORE_HALF`) can't be defined in each of three
  bodies in one object, so share them as Rust `macro_rules!` string fragments
  (or `.purgem` them at the end of each body). Rust mangles naked functions per crate version, so
  no global symbol remains. Naked functions are stable since Rust 1.88, below
  the libraries' 1.91 MSRV.
- Only one side has to change: 0.4.2's mangled names no longer clash with
  0.3.x's unmangled ones, so no 0.3 patch release is needed.
- Verify a second way: build a scratch binary that depends on crates.io
  `kodecs-h264` 0.3 and on this tree's `kodecs-h264` (through a renamed
  dependency), calls the decoder from each, and links on x86_64 Linux. Before
  the fix it reproduces the duplicate-symbol error.
- Guard against a repeat: fail `just check` if the built `kodecs-h264` rlib
  exports an unmangled global text symbol (`nm --defined-only --extern-only`).
  Keep it only if it costs well under a second.
- [#202](https://github.com/moq-dev/kodecs/pull/202) edits the same file;
  whichever lands second rebases.

## Closes

- [#214](https://github.com/moq-dev/kodecs/issues/214)
