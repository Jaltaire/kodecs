# [S] Return errors from kodecs-pipewire's loop source constructors

## Goal

[moq-dev/kodecs#294](https://github.com/moq-dev/kodecs/pull/294) denied the
panicking lints in `kodecs-pipewire`, but `Loop::add_io`, `add_idle`,
`add_event`, and `add_timer` keep a reasoned `#[expect]` because they return
no `Result`. libpipewire returns no source when `eventfd`, `timerfd_create`,
or `epoll_ctl` fails, as a long-running process near `RLIMIT_NOFILE` (EMFILE)
or `max_user_watches` hits, and for an fd it cannot poll, so these runtime
failures panic. Make the four return `Result<_, Error>` carrying the errno and
drop the `#[expect]`. This breaks the public API, so it lands with a `!` title.
