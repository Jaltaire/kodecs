# [M] Audit scheduled CI and cold builds

## Goal

Audit scheduled CI workflows and cold builds across the repository, propose concrete reductions or fixes, and update the baseline for the next run.

## Plan

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Gate `audit-ci` on the active Nightly and Nix-cache fixes rather than all of `m1` (rejected: keeping the `m1` milestone gate, which holds this audit behind multi-month codec work).

## Role

- advice

## Required

- [Fix failing Nightly Windows job](/quest/m0/fix-and-prune-nightly.md) - finishes the active Nightly Windows fix first
- [Remove Kani proofs and Nightly Kani job](/quest/m0/drop-kani.md) - removes the 2-hour Nightly Kani job first
- [Publish kodecs's dev shells to nix.moq.dev](/quest/m0/nix-cache-publish.md) - finishes the active Nix binary cache rollout first
- [Adopt kixel-ai/quest's shared setup-mbx action on Nightly](/quest/m1/ci-setup-mbx.md) - finishes the active Nightly mbx migration first
