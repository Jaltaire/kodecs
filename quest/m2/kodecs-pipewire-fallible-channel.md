# [XS] Return an error from kodecs-pipewire channel creation

## Goal

`kodecs_pipewire::channel::channel()` asserts that `eventfd` succeeded, so a
long-running process at `RLIMIT_NOFILE` panics with EMFILE instead of getting an
error. Unlike the loop source constructors
([moq-dev/kodecs#301](https://github.com/moq-dev/kodecs/pull/301)), this
`eventfd` is the crate's own and failing it touches no libpipewire state, so an
error is sound now. Make `channel()` return
`Result<(Sender<T>, Receiver<T>), Error>` carrying the errno. This breaks the
public API, so it lands with a `!` title.

## Related

- [kodecs-pipewire-fallible-api](/quest/m2/kodecs-pipewire-fallible-api.md) - `Receiver::attach`, which still aborts until libpipewire fixes its source failure path
