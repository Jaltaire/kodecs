# Migrating kodecs-vaapi

## kodecs-vaapi 0.4 -> 0.5

`OpenDrmDisplayError::LibvaUnavailable` holds a `kodecs_vaapi::LoadError`
instead of a `&'static str`. Format it with `Display` as before; it names the
library or symbol that failed to load.

`Decoder::decode` returns `DecodeError` instead of `anyhow::Error`, and
`DecodeExportedError::Decode` holds a `DecodeError<ExportedFrame>`. Both still
convert to `anyhow::Error` with `?`. A failed access unit no longer leaves the
pictures that came due before it queued for the next call: they are in
`DecodeError::frames`, so a caller that wants every picture takes them from the
error instead of waiting for the next call to return them. Ignoring the error
drops them; propagating it with `?` moves them into the `anyhow::Error`, which
holds them, exported surfaces included, until it is dropped. This includes the
pictures an export failure left queued for the next `Decoder::decode` when that
call fails. When `Decoder::decode_exported` fails both to decode the access unit
and to export the pictures already due, it now returns
`DecodeExportedError::Export` and logs the decode error, where it used to return
`DecodeExportedError::Decode`.
`DecodeError` displays as "decode the access unit" with `DecodeError::error` as
its source; print it with `{:#}`, before or after `?`, to see why.

```rust,no_run
# fn run(decoder: &mut kodecs_vaapi::decode::Decoder, unit: &[u8]) {
let frames = match decoder.decode(unit, 0) {
    Ok(frames) => frames,
    Err(err) => {
        eprintln!("dropped an access unit: {}", err.error);
        err.frames
    }
};
# drop(frames);
# }
```

`Surface` no longer implements `AsMut<D>`. Read the descriptor through
`AsRef`; a surface's descriptor cannot change while the surface lives, so build
a new surface to import different memory.

## kodecs-vaapi 0.3 -> 0.4

`encode::Config` is a plain struct again, without `Config::new`. Name every
field; these values are what `Config::new` filled in:

```rust,no_run
use std::num::NonZeroU32;

use kodecs_vaapi::encode::{Config, DEFAULT_MIN_QP, MAX_QP};
use kodecs_vaapi::{Codec, Color};

let config = Config {
    codec: Codec::H264,
    width: 1280,
    height: 720,
    framerate: 30,
    bitrate: 2_000_000,
    gop: NonZeroU32::new(60).unwrap(),
    qp: DEFAULT_MIN_QP..=MAX_QP,
    device: None,
    color: Color::infer(720),
};
```

`Display` is a cheap-clone handle, so drop `Arc` wherever it named one:
`Display::open_drm_display` returns a `Display`, pass `&display` to
`encode::probe` and `DmaBuf::import`, and `display.clone()` to
`vpp::Processor::with_display`.

`Decoder::decode_exported` returns `DecodeExportedError` and `flush_exported`
returns `ExportError`; both convert to `anyhow::Error` with `?`. A driver that
cannot export shows up as `ExportError::ExportPrime` or
`ExportError::UnexpectedFourcc`; `DecodeExportedError::Decode`, and `ExportError::Sync` with
`VA_STATUS_ERROR_DECODING_ERROR`, are the stream failing to decode. After an
export failure the batch is still queued, less a picture that failed to
decode: switch to
`Decoder::decode` or `Decoder::flush`, and its first call downloads those
pictures ahead of its own.

`Display::ptr_eq` replaces `Arc::ptr_eq` for checking that two displays are
the same one.

## kodecs-vaapi 0.2 -> 0.3

`encode::Config` is `#[non_exhaustive]`, so struct literals and struct
update syntax no longer compile outside the crate. Build it with
`Config::new(width, height, framerate, bitrate, gop)`, which picks H.264,
the first render node that encodes it, `Color::infer(height)`, and the
default QP range, then assign the fields you change:

```rust,no_run
use std::num::NonZeroU32;

use kodecs_vaapi::Codec;
use kodecs_vaapi::encode::{Config, DEFAULT_MIN_QP};

let mut config = Config::new(1280, 720, 30, 2_000_000, NonZeroU32::new(60).unwrap());
config.codec = Codec::H265;
config.qp = DEFAULT_MIN_QP..=34;
```

## From moq-vaapi

Depend on `kodecs-vaapi` and change imports to `kodecs_vaapi`, then follow
each section above from the bottom up. The 0.2 -> 0.3 section's
`Config::new` is gone in 0.4; build `encode::Config` as a struct literal
instead.
