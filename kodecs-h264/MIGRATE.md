# Migrating kodecs-h264

## kodecs-h264 0.4 -> 0.5

Replace `encoder.encode(frame, out)?` with `encoder.encode(frame, key, out)?`.
The first frame always starts with the SPS, PPS and an IDR picture. Pass
`false` for P pictures after it and `true` to start another sequence. To keep
every picture intra, pass `true` on every call. Each such picture is now an IDR.

`encode::Config`'s `qp` is now `rate`, an `encode::Rate`. Replace `config.qp = qp` with
`config.rate = Rate::Quantizer(qp)`; `Config::new` still starts at QP 26. To hold a bitrate
instead, set `Rate::Variable { bitrate }` or `Rate::Constant { bitrate }`, in bits per second.
The rate is fixed for the encoder's life: make a new `Encoder` to change it. A bitrate can raise
the stream's level, and `Encoder::new` fails with `Level` on one past every level's `MaxBR`.

## kodecs-h264 0.3 -> 0.4

`Decoder` takes each NAL unit through a `Decoding` handle that `Decoder::unit(tag)` returns,
which borrows the decoder until the unit ends, so units can't interleave. `Decoder::decode` is
gone:

- Replace `decoder.decode(nal, tag)?` with `decoder.unit(tag).finish_with(nal)?`.
- To decode a unit as its bytes arrive, call `unit.push(piece)?` for each piece, take the
  pictures ready so far with `unit.next_picture()`, then call `unit.finish()?`. Dropping the
  handle also ends the unit, but discards the error `finish` would return.
- `Picture::tag` is the tag of the unit holding the picture's first slice.

Pictures come out sooner. A picture is ready at its last macroblock, before its unit ends. A
stream whose VUI declares `max_num_reorder_frames`, or that uses picture order count type 2,
has its pictures output once more wait than it reorders, rather than when the buffer fills.
So a picture can come out before a later `push` or `finish` reports damage after its last
macroblock, and a stream that reorders more than it declares fails with `Error::Order` instead
of being output in order.

## kodecs-h264 0.2 -> 0.3

The parsers take everything 0.1's parser did, so MPEG-TS import and other remuxers can read
field-coded, high bit depth, 4:2:2, and 4:4:4 streams again. A decoder that took 0.2's
refusals as its scope check now calls `Sps::check_decoder_scope()` on the SPS of each slice
it decodes: it returns `Unsupported` unless the sequence is progressive 8-bit 4:2:0 without
transform bypass, `Range` for a level Table A-1 lacks for the profile, and `Level` when the
frame's sides, `max_num_ref_frames`, or the VUI's `max_dec_frame_buffering` exceed the
level's limits. Hand the `Parser` every unit, refused sequences included, so its NAL budget
follows the sequence the stream sent. Cache the result by the slice's `Arc<Sps>` pointer
(`Arc::ptr_eq`), since the parser hands out a new `Arc` only when an SPS arrives, and refuse
the slice when it fails; decoding resumes once the stream sends an SPS inside the scope.
Also refuse `SliceType::Sp`, `SliceType::Si`, and data partition A (`NaluType::SliceDpa`)
slices if the decoder lacks them.

### Units carry their parameter sets

- `Unit::Sps` and `Unit::Pps` carry the `Arc<Sps>` and `Arc<Pps>` the parser stored, not
  their ids. Read the id from the set (`sps.id`, `pps.id`).
- `Unit::Slice` is a struct variant, `Unit::Slice { nal, header, sps, pps }`, carrying the
  NAL header, whose type tells data partition A from a whole slice, and the `Arc<Sps>` and
  `Arc<Pps>` its header parsed against. Use those instead of looking the sets
  up with `Parser::pps(header.pps_id)` and `Parser::sps(pps.sps_id)`, which a later unit may
  have replaced; holding the `Arc`s also saves deep clones of the sets.
- `Parser::sps(id)` and `Parser::pps(id)` return `Option<&Arc<Sps>>` and
  `Option<&Arc<Pps>>`, for inspection.
- An SPS that can't read a stored PPS naming its id, such as a 4:4:4 SPS and a PPS with
  4:2:0 scaling lists, no longer drops it: `Parser::pps(id)` returns `None` and its slices
  fail with `Missing` until an SPS that reads it arrives, so a stream returning to its
  earlier sequence needn't resend the PPS.

### What the parsers take

- `Sps::parse` and `Parser` take `frame_mbs_only_flag` 0 (field pictures and MBAFF),
  `chroma_format_idc` 0 to 3 with separate colour planes, bit depths 8 to 14, and
  `qpprime_y_zero_transform_bypass_flag`. They still refuse a frame larger than the level's
  `MaxFS`, and a slice over its level's NAL size.
- A `level_idc` Table A-1 lacks for the profile is no longer `Range`: `Sps::limits` holds
  level 6.2's limits for it.
- `max_num_ref_frames` above `MaxDpbFrames`, sides past `Sqrt(8 * MaxFS)`, and a VUI
  `max_dec_frame_buffering` above `MaxDpbFrames` parse; `max_num_ref_frames` above 16 is still
  `Level`.
- Slice headers of SP and SI slices, and of data partition A, parse. Partitions B and C, slice
  groups, and the SVC and MVC extensions are still `Unsupported`.

### Fields

- `Sps` adds `chroma_format_idc`, `separate_colour_plane`, `bit_depth_luma`,
  `bit_depth_chroma`, `transform_bypass`, `frame_mbs_only`, and `mb_adaptive_frame_field`, and
  `chroma_array_type()`. `height_mbs` stays the frame's height, both fields included.
- `SliceHeader` adds `colour_plane_id`, `field_pic`, `bottom_field`, `sp_for_switch`, and
  `slice_qs`. In a field, `delta_pic_order_cnt_bottom` and `delta_pic_order_cnt[1]` are 0, as
  the syntax omits them; `num_ref_idx_l0_active` and `num_ref_idx_l1_active` go up to 32, and
  `Marking::Adaptive` holds up to `4 * max_num_ref_frames + 3` operations.
- `SliceType` adds `Sp` and `Si`, and `SliceType::inter()` says whether a slice uses list 0.
- `slice_qp` and `Pps::pic_init_qp` go down to `-QpBdOffsetY`, -36 at 14 bits.
- `Matrix::lists_8x8` holds six lists, 384 entries, in a 4:4:4 sequence; the chroma ones fall
  back to the list of their kind before them.
- `WeightTable::chroma_log2_denom` is 0, and each `Weight` carries the default chroma weights,
  when `chroma_array_type()` is 0.

### Writing

`Sps::write` and `SliceHeader::write` write the new fields. A field-capable SPS needs an even
`height_mbs`, and crop offsets must be whole crop units of its chroma format and frame or field
coding. Builders still build progressive 8-bit 4:2:0.

## kodecs-h264 0.2.1 -> 0.2.2

`Nalu::next` and `Parser::next` skip an empty Annex B unit (such as one between
`00 00 01` and a following `00 00 00 01`); they used to return `Err(Error::Range)` for it.
`Nalu::next` also skips a unit whose header `Nalu::new` refuses (a set
`forbidden_zero_bit`, a parameter set with `nal_ref_idc` 0, or an end of sequence or
stream with bytes after its header), so an error from it now means the stream holds no
more, and a loop over it can stop on `Err`. `Parser::next` still returns
`Err(Error::Range)` for such a unit, since it may have been a replacement parameter set
that later slices would otherwise parse against the old one, and per-unit parse errors
such as `Missing` for a slice before its PPS, each after moving past the unit: keep
calling it until `Ok(None)` or the stream is empty. To see every unit, malformed ones
included, split the stream with `split_annex_b` and pass each unit to `Nalu::new`.

## kodecs-h264 0.1 -> 0.2

The crate root now holds the progressive parsers and a writer for them. Version 0.1's
parser, builders, writer, and bit reader are gone, with the `syntax` module whose
types the root now re-exports. Replace `kodecs_h264::syntax::` with `kodecs_h264::`.

### Scope

`Sps::parse`, `Parser`, and the slice header parse progressive 8-bit 4:2:0
streams up to High profile. They return `Error::Unsupported` for interlaced
(`frame_mbs_only_flag` 0), 4:2:2, 4:4:4, high bit depth, slice groups, data
partitioning, SP and SI slices, and the SVC and MVC NAL unit types. They return
`Error::Level` for streams that exceed their level's frame size, DPB, or
reference limits. For catalog and timing fields of any SPS, use
`SpsMetadata::parse(nal, max_bytes)`. Its `width` and `height` are cropped luma
samples, including both fields for interlaced video. Its `vui` distinguishes a
parsed VUI, an absent VUI, and an invalid VUI. This replaces
`Sps::parse_without_vui`.

### Errors

`Error` is a fieldless, non-exhaustive `Copy` enum: `Eof`, `NoStopBit`, `Golomb`, `Range`,
`Budget`, `Level`, `Unsupported`, and `Missing`. `Missing` replaces
`MissingSps` and `MissingPps`. `Range` replaces `Range { .. }`, `Fit`, and
`Invalid`. A NAL unit of the wrong type for the call is `Range`, and a stream
without a start code is `Ok(None)`. The `Result` alias is gone.

### Framing and the parser

- `Parser::new(max_bytes)` takes the application's largest raw NAL unit size.
  `parser.parse(nal)` takes one NAL unit starting at its header, and
  `parser.next(&mut remaining)` takes an Annex B stream. Both count transport
  padding. After an SPS arrives, framing uses the largest NAL CPB size of the
  stored SPSs, capped by `max_bytes`, and each PPS and slice also pays its
  full transport length against the SPS it references. A parameter set that
  fails to parse drops the stored one of its id; with no SPS stored, framing
  uses `max_bytes`.
- Match `Unit::Sps(id)`, `Unit::Pps(id)`, `Unit::Slice(header)`, or
  `Unit::Other(type)`. Look up stored parameter sets with `sps(id)` and
  `pps(id)`. An updated SPS reparses the PPSs that refer to it.
  `parse_sps`, `parse_pps`, `parse_slice_header`, `get_sps`, and `get_pps` are
  gone.
- `Nalu::new(nal, max_bytes)` and `Nalu::next(&mut remaining, max_bytes)`
  replace the `Cursor`-based framing. A budget error discards the remaining
  Annex B input without searching it.
- `NaluHeader { ref_idc, type_ }` keeps its fields. `NaluType` keeps its
  variants, `new`, and `value`. Its `From<u8>`, `is_slice`, and
  `NaluHeader::{new, idr_pic_flag, is_end, len}` are gone. `Unit::Other`
  carries the `NaluType`.

### Fields

| 0.1 | 0.2 |
| --- | --- |
| `Sps::width()`, `height()` | `16 * width_mbs` and `16 * height_mbs` |
| `Sps::visible_rectangle()` | those sizes less the `crop` offsets, which are in luma samples |
| `seq_parameter_set_id`, `pic_parameter_set_id` | `id` |
| `pic_width_in_mbs_minus1`, `pic_height_in_map_units_minus1` | `width_mbs`, `height_mbs` |
| `log2_max_frame_num_minus4`, `log2_max_pic_order_cnt_lsb_minus4` | `log2_max_frame_num`, `PicOrderCnt::Lsb { log2_max_lsb }` |
| `pic_order_cnt_type` and its fields | `pic_order_cnt: PicOrderCnt` |
| `profile_idc: u8`, `level_idc: u8`, `Sps::level()` | `profile: Profile`, `level: Level`, and `Limits::new(profile, constraint_set3, level)` for the level's limits |
| `*_flag` booleans | the name without `_flag`, such as `entropy_coding_mode` |
| `vui_parameters_present_flag` and `vui_parameters` | `vui: Option<Vui>`, whose parts are each an `Option` |
| `Pps::sps` | `Pps::sps_id`, looked up with `Parser::sps` |
| `*_minus1` reference counts, `pic_init_qp_minus26`, `slice_qp_delta` | the decoded counts, `pic_init_qp`, and `slice_qp` |
| `Slice { header, nalu }` | `Unit::Slice(header)`; the caller keeps the NAL unit |
| `RefPicListModification`, `PredWeightTable`, `RefPicMarking` | `Modification`, `WeightTable`, `Marking` and `Mmco` |
| `header_bit_size` | unchanged: NAL and slice header bits, emulation prevention excluded |

`SliceHeader::field`, `Field`, `MaxLongTermFrameIdx`, `Point`, and `Rect` are
gone, as are the slice header's `n_emulation_prevention_bytes`,
`pic_order_cnt_bit_size`, and `dec_ref_pic_marking_bit_size`.
`RefPicListModification::abs_diff_view_idx_minus1` (MVC) was never parsed or
written and is gone.

### Profiles and levels

`Profile` and `Level` hold every value: `Profile::new(profile_idc)` and
`Level::new(level_idc)` return `Unknown(value)` for a value no other variant
names, where `TryFrom<u8>` refused it, and `value()` replaces `as u8`.
`Profile` adds `High444P`, `Cavlc444Intra`, and the scalable, multiview, MFC,
and depth profiles. `Level::L2_0` is now `L2`. `Level` no longer derives
`Default`, `PartialOrd`, or `Ord`. Compare the `Limits` fields (`max_fs`,
`max_dpb_mbs`, `max_nal_bytes`) instead. `Limits::new`
returns `Range` for an unknown level.

### Writing

- `Sps::write(ref_idc, &mut out)` and `Pps::write(ref_idc, &mut out)` append
  an Annex B NAL unit with a four-byte start code, as before. `nal_ref_idc`
  must be nonzero.
- `SliceHeader::write(nal, &sps, &pps, &mut out)` takes the NAL header and
  both parameter sets, and returns the padding bit count as before. A header
  ending in two zero bytes gets no trailing emulation prevention byte, since
  the slice data decides whether one is needed.
- `SpsBuilder::new(profile, level)` replaces the `profile_idc` and
  `level_idc` setters. The builder requires `resolution(width, height)` and
  sets `id`, `constraint_flags`, `log2_max_frame_num`,
  `pic_order_cnt`, `max_num_ref_frames`, `direct_8x8_inference`, and `vui`.
  `PpsBuilder::new(&sps)` sets `id`, `entropy_coding_mode`,
  `num_ref_idx_l0_default_active`, `pic_init_qp`,
  `deblocking_filter_control_present`, and `transform_8x8_mode`.
  `SliceHeaderBuilder::new(&sps, &pps, slice_type)` sets
  `first_mb_in_slice`, `frame_num`, `pic_order_cnt_lsb`, and `idr_pic_id`.
  Each `build` returns a `Result`, the value as the parser reads it back, so
  a builder returns only what parses. `SliceHeaderBuilder::build` takes the
  `NaluHeader`.
- These setters are gone, since nothing used them:
  `SpsBuilder::{mb_adaptive_frame_field_flag, delta_pic_order_always_zero_flag,
  seq_scaling_matrix_present_flag}` (the last set the flag over all-zero lists,
  which the writer marked absent, so a decoder used Table 7-2's defaults),
  `PpsBuilder::num_ref_idx_l1_default_active`, and the five `num_ref_idx_*`
  setters of `SliceHeaderBuilder`. A slice header signals an override when
  its counts differ from the PPS's defaults. `frame_mbs_only_flag`,
  `chroma_format_idc`, and the bit depths are fixed at progressive 8-bit
  4:2:0.

- Other 0.1 setters map as follows:
  - `SpsBuilder`: `seq_parameter_set_id` is `id`, and `direct_8x8_inference_flag`
    is `direct_8x8_inference`. `log2_max_frame_num_minus4` and
    `max_frame_num` are `log2_max_frame_num`. `pic_order_cnt_type`,
    `log2_max_pic_order_cnt_lsb_minus4`, and `max_pic_order_cnt_lsb` are
    `pic_order_cnt(PicOrderCnt::..)`. `vui_parameters_present`,
    `aspect_ratio_idc`, `sar_resolution`, `aspect_ratio`, `timing_info`,
    `video_signal_type`, `bitstream_restrictions_present`,
    `max_num_reorder_frames`, and `max_dec_frame_buffering` are one
    `vui(Vui { aspect_ratio, video_signal, timing, restriction, .. })`.
    `frame_crop` and `frame_crop_offsets` are gone: `resolution` crops the
    right and bottom. For another crop, set `crop` on the built `Sps` before
    `write`, and parse the result to check it. `build` returns a `Result<Sps>`,
    not an `Arc`.
  - `PpsBuilder::new` takes `&Sps`. `pic_parameter_set_id` is `id`, and
    `pic_init_qp_minus26` and `pic_init_qp(u8)` are `pic_init_qp(i32)`.
    `num_ref_idx_l0_default_active_minus1` is
    `num_ref_idx_l0_default_active`, and the `*_flag` setters drop `_flag`.
  - `SliceHeaderBuilder::new(&sps, &pps, slice_type)` replaces `new(&pps)` and
    `slice_type`. `frame_num`, `pic_order_cnt_lsb`, and `idr_pic_id` take
    `u32`.

### Bit reader

`BitReader::new(data)` reads an unescaped, length-delimited payload and returns
a `Result`. For escaped input, call `unescape(payload, max_bytes)` first, which
also refuses the byte sequences 7.4.1 forbids. `BitReader::ebsp`,
`num_epb`, `num_bits_left`, and `finish` are gone, and `position()` counts RBSP
bits read. Fixed-width and unsigned Exp-Golomb reads return `u32`, signed reads
return `i32`, and `read_ue_max` and `read_se_bounded` check the range. Use a
checked conversion where a narrower type is needed. `more_data()` includes
every supplied bit. `escape(rbsp, &mut out)` now ends a payload that finishes
in two zero bytes with an emulation prevention byte, so Annex B framing keeps
them.
