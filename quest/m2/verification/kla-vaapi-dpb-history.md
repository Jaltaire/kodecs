# [S] Model-check kodecs-vaapi H.264 and H.265 DPBs with kla::history

## Goal

Exhaustively check bounded picture-management sequences on `kodecs-vaapi`'s
real H.264 and H.265 `Dpb<u8>` state machines using `kla::history` inside
`just test` / `just ci` on Linux (without GPU hardware), catching buffer-limit,
bumping, POC-ordering, and surface-handle leaks without refactoring H.265's
`Rc<RefCell<PictureData>>`. Non-goals: re-proving `kodecs-h264`'s Verus-verified
DPB or modeling libva FFI calls (covered by the offline `VaApi` mock in `kodecs-vaapi/src/mock.rs`).

## Plan

Settled (2026-12-11, `/quest-plan`):

- ✅ Use bounded `kla::history` on `kodecs-vaapi`'s H.264 and H.265 `Dpb<u8>`
  once released rather than expanding Verus off `kodecs-h264` or refactoring
  H.265's `Rc<RefCell<PictureData>>` into `Clone + Eq + Hash` (rejected:
  skipping VA-API DPBs or re-expanding Verus).
- ✅ Run both models in `just test` / `just ci` on Linux with
  `kla.opt-level = 3` in `[profile.dev.package]` and depth bounds tuned to a few
  seconds total (rejected: Nightly-only `#[ignore]` models).

Implementation:

- Add `kla` (at the release shipping `kla::history`) under
  `[target.'cfg(target_os = "linux")'.dev-dependencies]` in
  `kodecs-vaapi/Cargo.toml` (so non-Linux builds keep `kodecs-vaapi` as a
  zero-dep stub), and ensure `kla.opt-level = 3` is set in root `Cargo.toml`
  `[profile.dev.package]`.
- **H.264 DPB history model (`codec/h264/dpb.rs`)**:
  - Replay a small 3-slot `Dpb<u8>` across bounded sequences (depth 4 to 5) of
    IDR, short-term reference, non-reference, MMCO operations (unmark
    short/long-term, assign long-term, clear/MMCO 5), bump, and drain.
  - Assert `len() <= max_num_pics`, strictly monotonic output POC between
    clears on conforming histories (where reordering does not exceed the SPS
    limit), bounded `reorder_shortfall` with every late picture decoded behind
    `last_output_poc` raising `reorder_shortfall` (while `reorder_limit() < max_num_pics`)
    on histories that understate reorder depth, no duplicate or orphaned handle
    IDs, and no panics on erroring MMCOs.
- **H.265 DPB history model (`codec/h265/dpb.rs`)**:
  - Replay a small 3-slot `Dpb<u8>` across bounded sequences (depth 4 to 5) of
    IDR/CRA, short-term and long-term RPS updates, `needs_bumping`/`bump`,
    `mark_all_as_unused_for_ref`, `drain`, and `clear`.
  - Assert `entries().len() <= max_num_pics`, monotonic output POC on
    conforming histories between resets (restarting POC tracking on both
    `drain()` + `clear()` and direct IDR `clear()`), `output_overdue`
    consistency, no `needed_for_output` entries remaining after `drain()`, and
    `entries().is_empty()` after the full reset (`drain()` + `clear()`, or
    direct `clear()`).
- **Verification**:
  - Add `.find(...)` witnesses reaching full-DPB bump, long-term reference
    replacement, and drain, and confirm each invariant fails on a temporarily
    broken variant during development.

## Hosts

- linux - `kodecs-vaapi` is Linux-only (`#![cfg(target_os = "linux")]`)

## Waiting

- kixel-ai/kla: release `kla` with the bounded `History` API (`https://github.com/kixel-ai/kla/blob/main/quest/m1/history/serial.md`); verify with `cargo info kla` and `https://docs.rs/kla`
