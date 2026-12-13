# [S] Return errors from kodecs-pipewire's loop source constructors

## Goal

`Loop::add_io`, `add_idle`, `add_event`, and `add_timer` (and
`channel::Receiver::attach`, which wraps `add_io`) abort the process with the
errno when libpipewire returns no source, as at `RLIMIT_NOFILE` (EMFILE),
`max_user_watches`, or for an fd it cannot poll.
[moq-dev/kodecs#301](https://github.com/moq-dev/kodecs/pull/301) chose abort
because libpipewire's failure path frees the source while it is still linked
into the loop (`spa/plugins/support/loop.c` `get_source`, then
`error_exit_free: free(source)`, through 1.6.11 and upstream master), so
returning an error lets safe code reach a use-after-free on that loop.

Once a libpipewire release unlinks the source before freeing it, make the five
return `Result<_, Error>` carrying the errno (`Error::SpaError`, or
`Error::CreationFailed` if errno is unset), require that release at load time
so older ones fail `kodecs_pipewire::load()` rather than corrupt a loop, and
replace `source_or_abort` and its subprocess test with a real-failure test
(`add_io` on fd -1 returns `EBADF` and the loop stays usable). This breaks the
public API, so it lands with a `!` title.

## Waiting

- Maintainer: post the libpipewire use-after-free on freedesktop GitLab (gitlab.freedesktop.org/pipewire/pipewire)? It is outside the authorized orgs, so no agent may file it unasked. Proposed report: "spa loop: `loop_add_io`, `loop_add_event`, `loop_add_timer`, and `loop_add_signal` free a source still linked into `impl->source_list` on failure. `get_source` appends the new source to `source_list`; when `eventfd`, `timerfd_create`, `signalfd`, or `spa_system_loop_add` (`epoll_ctl`) then fails, `error_exit_free` calls `free(source)` without `spa_list_remove(&source->link)`. The next source insert writes through the freed node, and `loop_destroy`/`impl_clear` walks it (reproduced as an abort in `remove_from_poll` after `pw_loop_add_io` on fd -1, on 1.6.11 and master). Fix: `spa_list_remove(&source->link)` before `free(source)` on each `error_exit_free` path."
  - File it as proposed (Recommended) - the fix is one line per path, and this quest cannot start until a release ships it.
  - Don't file it - kodecs-pipewire keeps aborting, and this quest stays waiting on someone else to find and fix the bug.
- pipewire/pipewire: a libpipewire release that unlinks a failed source before freeing it, checked by reading `error_exit_free` in that release's `spa/plugins/support/loop.c`.

## Related

- [kodecs-pipewire-fallible-channel](/quest/m2/kodecs-pipewire-fallible-channel.md) - the other kodecs-pipewire constructor that panics on EMFILE, but without the libpipewire bug
