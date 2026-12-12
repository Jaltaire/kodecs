# [M] Audit the docs

## Goal

Audit repository documentation, crate lists, and downstream adoption claims against the code, plan follow-up fixes, and update the baseline for the next run.

## Plan

Baseline audited commit: `d796e0364de70e029f2ebee3f3bf494f7d6fc264`.

Check the root crate list against the workspace manifest and crates.io API.
Verify downstream adoption claims against the downstream manifests or published
dependency metadata. Check HTTP links with GET and verify fragments where a
guide has moved. Use the existing `just check` and `just test` for rustdoc and
doctests. For a missing-docs inventory, count handwritten exports separately
from generated bindings.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate).

## Role

- advice

## Scheduled

- 2026-12-08 - earliest start date
