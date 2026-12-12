# [XL] Audit agent instructions

## Goal

Audit repository agent instructions and skill stubs against recent session evidence and current harness guidance, propose edits, and update the baseline for the next run.

## Plan

Baselines from the first run (2026-12-01, cutoff `d796e03`, the repository's whole life: PRs 1-28 from 2026-11-29):

- Hosts read: nixos, desktop, fedora, mini, kixtop. `quest messages` dropped other repositories' entries (unnamed directories in parentheses): nixos 16 (4), desktop 67 (48), fedora 26 (7), mini 12 (1), kixtop 15 (5). 103 transcripts had a kodecs working directory, about half of them `quest review` seats. Each host also has a `~/work/k264` checkout, whose origin redirects here: run `quest messages` there too (desktop had 7 entries).
- Sizes: `AGENTS.md` 1,318 bytes and 13 lines after this run (Claude Code's target is under 200 lines; Codex reads 32 KiB). Ten vendored quest skills in each of `.claude/skills/` and `.agents/skills/`, descriptions 118-228 characters each and 1,649 in total. The longest is far under Claude Code's 1,536 per skill and the Agent Skills spec's 1,024, and the total far under Codex's 8,000-character list fallback.
- Loading: Claude Code 2.1.277 and later reads `AGENTS.md` itself when no `CLAUDE.md` sits at or above the working directory; the hosts ran 2.1.322-2.1.332 and none has one above its checkouts, so kodecs needs no `CLAUDE.md`. Codex 0.172.0 loaded `AGENTS.md` in 27 of 30 sessions.
- Guidance read 2026-11-30: every link in `quest guide prompting`, plus the Opus 5.5, Sonnet 5.5, and Fable 5.2 prompting pages and OpenAI's GPT-6.2 guide.

The maintainer kept all four of this run's `AGENTS.md` edits: the shorter Commands section, the deleted release rule, "GPU tests", and the `kio` exception.

Kept rules and why:

- `nix develop --command just ci` before pushing: every pushing session ran it. The prefix stays for CI and harnesses without the dotfiles dev-shell hook.
- No MoQ crate or concept: no violation; it is the repository's boundary.
- The cross-repo `[patch.crates-io]` rule: the step happens in moq-dev/moq, but agents developing here need it.
- GPU and vivid tests: followed every time it applied.
- The `quest context` line: quest vendors it.
- No crate-naming rule: `README.md` and moq-dev/moq's kodecs epic name the crates still to move.
- No trusted-publisher rule: adding a crate's trusted publisher is a one-time step (https://github.com/moq-dev/kodecs/pull/22#issuecomment-7320840372).

Check first:

- Whether agents use `just fuzz` from the dev shell without setting up a toolchain by hand.
- Whether agents still review kodecs from clones under a moq-dev/moq worktree's `.tmp/`, where moq's `AGENTS.md` loads too.

No `Required` on m1: m1 also holds kodecs-h264's decoder, which would hold this audit for months.

## Role

- advice

## Scheduled

- 2026-12-08 - one week after the last run
