# [S] Seal kodecs-pipewire's fixed-size POD trait and drop its placeholder choice flag

## Goal

[moq-dev/kodecs#297](https://github.com/moq-dev/kodecs/pull/297) documented
`CanonicalFixedSizedPod::encode` and `decode` and `ChoiceFlags::_FAKE`, but they
are internal serialization hooks and a placeholder bit that callers should
never touch. Make them non-public: move `encode`/`decode` to a private
supertrait (sealing `CanonicalFixedSizedPod` so only the crate's scalar and pair
types implement it), and replace `_FAKE` with an empty `ChoiceFlags` (SPA
defines no choice flags). moq-dev/moq's `moq-video` uses the trait only as a
generic bound and `ChoiceFlags::empty()`, so it keeps compiling. Sealing forbids
outside impls, which is free only until kodecs-pipewire's first crates.io
release; after it, land with a `!` title.
