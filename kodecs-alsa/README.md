# kodecs-alsa

Linux ALSA PCM streaming, poll descriptors and device enumeration. The crate is empty on other platforms.

Call `load()` to probe for `libasound.so.2`. To select a trusted, ABI-compatible
library at a specific path, call the unsafe `load_from(path)` first. The process
caches the first selection even if loading fails.
See the [migration guide](MIGRATE.md) for changes to constructors and error handling.

The safe wrappers are adapted from alsa-rs under MIT or Apache-2.0. The crate includes the upstream license notices. [Upstream repository](https://github.com/diwic/alsa-rs)

## Upstream

Adapted from alsa-rs 0.11.0
([`f4e5d2be`](https://github.com/diwic/alsa-rs/commit/f4e5d2be8a)). Last checked
on 2026-12-04 through `master` at
[`ffc02b01`](https://github.com/diwic/alsa-rs/commit/ffc02b0173) (0.12.1 plus two
commits), with no published advisories for `alsa` or `alsa-sys`:

| Upstream change | Disposition |
| --- | --- |
| [`72acbe28`](https://github.com/diwic/alsa-rs/commit/72acbe2841), timespec/time64 stack overflow | Already covered: `pcm::Timestamp` reads through a 16-byte buffer that fits both layouts. |
| [`ffc02b01`](https://github.com/diwic/alsa-rs/commit/ffc02b0173), fallible PCM device iteration | Already covered: `ctl::DeviceIter` yields errors. |
| [`62722db3`](https://github.com/diwic/alsa-rs/commit/62722db312), [`ca3c84b8`](https://github.com/diwic/alsa-rs/commit/ca3c84b865), timespec build fixes | Not applicable: the crate does not use libc's `timespec` for ALSA timestamps. |
| UMP and rawmidi changes, `hw_free`, `open_with_flags`, backend type, alsa-sys bumps | Skipped: new API with no consumer, or dependency bumps. |

Only regenerating the checked-in FFI table requires ALSA development headers and bindgen. Run `bindgen.sh` with the path to `alsa/asoundlib.h`.
