# [XS] Keep kodecs-pipewire's test sockets under the Unix path limit

## Goal

`kodecs-pipewire`'s tests pass whatever `TMPDIR` is. Each test daemon's runtime directory sits under `std::env::temp_dir()`, and PipeWire binds `<dir>/pipewire-0-manager`, so a deep `TMPDIR` overflows the 108-byte `sun_path` limit and every test fails with "File name too long" (pipewire exits with code 220).

## Plan

Found in [moq-dev/kodecs#263](https://github.com/moq-dev/kodecs/pull/263): an agent host's `TMPDIR` (`/tmp/agent-1000/claude-<id>/nix-shell.<x>/`) plus a nested `nix develop`'s own `nix-shell.<y>/` pushed the socket path to 112 bytes. That PR stops the nesting, so the path is now about 95 bytes on that host: a little deeper still fails.

- Create the daemon directory under `/tmp` rather than `temp_dir()` (the tests run only on Linux), keeping its exclusive `create_dir` claim, and assert the socket path fits before spawning so a failure names its cause.
- Check that the fix fails as before on the broken variant (a long `TMPDIR`) and passes after.
