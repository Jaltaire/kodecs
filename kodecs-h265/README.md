# kodecs-h265

H.265 bitstream syntax for Rust: NAL units, video, sequence, and picture
parameter sets with their VUI and HRD, and slice segment headers, parsed.

- `Sps::parse` takes one SPS NAL unit starting at its two header bytes, and
  `Sps::parse_without_vui` keeps nothing from the VUI and checks none of its
  values, for an encoder whose VUI breaks the specification's constraints.
  `Vps::parse` does the same for a VPS.
- `Parser` keeps a stream's parameter sets and parses slice segment headers
  against them, reading a PPS again when the SPS it names changes.
  `SliceHeader::header_bit_size` locates the slice data.
- `Nalu::next` splits an Annex B stream, skipping units whose header is invalid.

Each parse of a NAL unit takes a byte budget, refusing a larger NAL unit with
`Error::Budget` before reading it, and an SPS whose picture holds more samples
than its level allows is `Error::Level`.

The parser reports malformed syntax as an `Error`, never a panic. It reads the
base layer: NAL units of a higher layer, and the multilayer and 3D extensions
only they use, are `Error::Unsupported`. The
[fuzz target](https://github.com/moq-dev/kodecs/tree/main/kodecs-h265/fuzz)
exercises parsing whole streams. [Migration notes](MIGRATE.md) cover each breaking release.

Bits are read with `kodecs-h264`'s reader and emulation prevention removal, since
that syntax is the same in both codecs; neither is part of this crate's API, and
`kodecs-h264` is built without its decoder and encoder. The parser started as
[discord/cros-codecs](https://github.com/discord/cros-codecs), a fork of
ChromiumOS's cros-codecs, and keeps its [BSD-3-Clause license](LICENSE).
