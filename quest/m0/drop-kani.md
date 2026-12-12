# [S] Remove Kani proofs and Nightly Kani job

## Goal

Remove Kani from the repository, Nix dev shells, `justfile`, and Nightly CI:
delete `nix/kani.nix`, `devShells.kani`, `just kani`, Nightly's `Kani` job,
`kodecs-h264/src/decode/proofs.rs`, and all `cfg(kani)` annotations and doc
references, leaving Verus frozen on `kodecs-h264`'s existing verified surface.

## Plan

Settled (2026-12-10, `/quest-plan` scope audit):

- ✅ Delete Kani and keep Verus frozen on `kodecs-h264`'s current surface
  (parsers, reference picture management, and kernel call contracts in
  `just ci`) (rejected: deleting both Kani and Verus; moving Kani onto a
  path-filtered `main` workflow while keeping it). Kani burns ~220 CPU-minutes
  (5 GiB RAM per harness, x86_64-only custom Nix bundle) to prove scalar
  kernels that ITU-T conformance tests and differential fuzzing already check
  bit for bit.

Implementation:

- Delete `nix/kani.nix`, `devShells.kani` in `flake.nix`, `just kani` in
  `justfile`, and the `kani` job in `.github/workflows/nightly.yml`.
- Delete `kodecs-h264/src/decode/proofs.rs` and its `mod proofs` declaration,
  plus all `#[cfg(kani)]` / `#[cfg(not(kani))]` guards in `kodecs-h264` and
  `cfg(kani)` from `[workspace.lints.rust]` `unexpected_cfgs` in root
  `Cargo.toml`.
- Update `README.md` (and `kodecs-h264/README.md` if it mentions Kani) to
  remove `just kani` references.
- Validate with `just ci` and `actionlint`.

## Related

- [H.264 asm symbols](/quest/m0/kodecs-h264-asm-symbols.md) - touches `kodecs-h264/src/decode/mc/kernels.rs` (`cfg(kani)` guard)
