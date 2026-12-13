# [S] Enforce one kodecs-v4l stream per queue

## Goal

Two `io::mmap::Stream`s can no longer share one `Device` queue. Today a
second `Stream::with_buffers` on a stopped queue, from the same `Device`,
succeeds: vb2's `VIDIOC_REQBUFS` orphans the first stream's buffers and
allocates new ones. The first stream then reads stale memory, queues the
second's buffer indices, and when it drops, frees the second's buffers. The
memory stays mapped, so this is wrong output, not undefined behavior.
[moq-dev/kodecs#264](https://github.com/moq-dev/kodecs/pull/264) documents the
hazard on `Stream`.

## Plan

Track the queue types that have a live stream on the shared `device::Handle`.
`with_buffers` fails with `io::ErrorKind::ResourceBusy` for a type already in
use, and the stream's `Arena` releases its type on drop. Unit-test the claim
on the handle directly, and add a `vivid` test that opens a second stream.

## Waiting

- Maintainer: Should kodecs-v4l reject a second mmap stream on the same queue,
  or leave it as documented misuse? Rejecting it costs one lock on the handle
  and stops a quiet stale-frame bug. Leaving it as is keeps the crate as thin
  as upstream `v4l`, which also allows it.
  - Enforce it (Recommended) - the misuse fails loudly where it starts, for one mutex
  - Keep it documented only - no new state, and callers who open two streams keep stale frames
