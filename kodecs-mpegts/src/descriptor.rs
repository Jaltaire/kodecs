//! DVB audio descriptors and the Opus-in-TS control header.
use crate::{
	Result,
	error::{Context, bail, ensure, malformed},
};
use bytes::Bytes;

/// A descriptor with an opaque body, without the tag and length bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
	/// Descriptor tag.
	pub tag: u8,
	/// Descriptor payload.
	pub data: Bytes,
}

/// Audio format signalled on a DVB private data PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dolby {
	/// AC-3 audio.
	Ac3,
	/// Enhanced AC-3 audio.
	Eac3,
}
/// Whether any PMT registration descriptor (tag 0x05) names `format`, the 4-byte
/// `format_identifier` identifying the codec of a private-data (0x06) stream. A stream can carry
/// several, such as a mux's own beside the codec's.
pub fn registered(descriptors: &[Descriptor], format: &[u8; 4]) -> bool {
	descriptors
		.iter()
		.any(|d| d.tag == 0x05 && d.data.get(..4) == Some(&format[..]))
}

/// The Dolby audio a DVB private-data (0x06) stream's AC-3 (0x6a) or enhanced AC-3 (0x7a)
/// descriptor names (ETSI EN 300 468 Annex D), whichever comes first.
pub fn dvb_dolby(descriptors: &[Descriptor]) -> Option<Dolby> {
	descriptors.iter().find_map(|d| match d.tag {
		0x6a => Some(Dolby::Ac3),
		0x7a => Some(Dolby::Eac3),
		_ => None,
	})
}

/// The OpusHead implied by the DVB extension descriptor (tag 0x7f, ext tag 0x80).
///
/// Codes 0x00..=0x08 follow the plain Opus-in-TS table (and ffmpeg's demuxer): 0 is dual
/// mono read as one stereo stream, and 1..=8 is that many channels, family 0 up to stereo
/// and the Vorbis family 1 mapping above it. The packet shape of code 0 is one coupled
/// stream either way, so this keeps the family 0 head those streams already imported with.
///
/// 0x80 and 0x82..=0x88 are the other named layouts in Table 4-3 of the Opus-in-TS draft
/// (Xiph's "ETSI TS opus" v0.1.3, never published by ETSI): two
/// independent mono streams, and the uncoupled family 1 tables ffmpeg writes as
/// `0x80 | channels` and then does not read back. 0x81 carries the layout in the
/// descriptor (channel count, mapping family, then the stream counts and table,
/// bit-packed). A reserved code, or an explicit layout that does not parse, refuses this
/// stream. A stream with no extension descriptor stays stereo.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "the second byte was read above and the channel code selects at most eight entries"
)]
pub fn opus_config(descriptors: &[Descriptor]) -> Result<OpusConfig> {
	let Some(data) = descriptors
		.iter()
		.find(|d| d.tag == 0x7f && d.data.first() == Some(&0x80))
		.map(|d| d.data.as_ref())
	else {
		return Ok(OpusConfig::plain(2));
	};
	let Some(&code) = data.get(1) else {
		bail!("Opus extension descriptor has no channel_config_code");
	};

	match code {
		0 => Ok(OpusConfig::plain(2)),
		1..=2 => Ok(OpusConfig::plain(u32::from(code))),
		3..=8 => vorbis(code),
		0x80 => {
			ensure!(data.len() == 2, "trailing bytes after Opus channel_config_code 0x80");
			mapped(2, 255, 2, 0, &[0, 1])
		}
		0x81 => explicit_layout(&data[2..]),
		0x82..=0x88 => {
			ensure!(
				data.len() == 2,
				"trailing bytes after Opus channel_config_code 0x{code:02x}"
			);
			let channels = code - 0x80;
			const IDENTITY: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
			mapped(u32::from(channels), 1, channels, 0, &IDENTITY[..channels as usize])
		}
		_ => bail!("reserved Opus channel_config_code 0x{code:02x}"),
	}
}

/// Channel layout signalled in a DVB Opus extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpusConfig {
	/// Output channel count.
	pub channels: u32,
	/// Mapping of output channels to decoded channels, absent for family zero.
	pub mapping: Option<Mapping>,
}
impl OpusConfig {
	fn plain(channels: u32) -> Self {
		Self {
			channels,
			mapping: None,
		}
	}
}
/// Explicit stream counts and mapping in OpusHead order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
	/// Opus channel mapping family.
	pub family: u8,
	/// Number of coded streams.
	pub streams: u8,
	/// Number of coupled streams.
	pub coupled: u8,
	/// Output channel indices, with 255 indicating silence.
	pub table: Vec<u8>,
}
/// The family 1 stream counts and table for 1 to 8 channels, as libopus and
/// RFC 7845 §5.1.1.2 lay out the Vorbis channel orders.
const VORBIS: [(u8, u8, &[u8]); 8] = [
	(1, 0, &[0]),
	(1, 1, &[0, 1]),
	(2, 1, &[0, 2, 1]),
	(2, 2, &[0, 1, 2, 3]),
	(3, 2, &[0, 4, 1, 2, 3]),
	(4, 2, &[0, 4, 1, 2, 3, 5]),
	(4, 3, &[0, 4, 1, 2, 3, 5, 6]),
	(5, 3, &[0, 6, 1, 2, 3, 4, 5, 7]),
];

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "Vorbis codes are 3 through 8"
)]
fn vorbis(channels: u8) -> Result<OpusConfig> {
	let (streams, coupled, table) = VORBIS[usize::from(channels - 1)];
	mapped(u32::from(channels), 1, streams, coupled, table)
}
#[expect(clippy::arithmetic_side_effects, reason = "two u8 stream counts fit u16")]
fn mapped(channels: u32, family: u8, streams: u8, coupled: u8, table: &[u8]) -> Result<OpusConfig> {
	ensure!(
		family != 3 && (family != 1 || channels <= 8),
		"unsupported Opus mapping family or channel count"
	);
	ensure!(
		family != 2 || (channels >= 4 && channels.isqrt().pow(2) == channels),
		"unsupported Opus ambisonic layout"
	);
	let decoded = u16::from(streams) + u16::from(coupled);
	ensure!(
		table.iter().all(|&entry| entry == 255 || u16::from(entry) < decoded),
		"invalid Opus mapping table"
	);
	Ok(OpusConfig {
		channels,
		mapping: Some(Mapping {
			family,
			streams,
			coupled,
			table: table.to_vec(),
		}),
	})
}

/// The bit-packed layout after `channel_config_code` 0x81 (Opus-in-TS draft Table 4-2).
///
/// `channel_count` and `mapping_family` are bytes. Family 0 stops there. Otherwise
/// `stream_count - 1`, `coupled_stream_count`, and each `channel_mapping` entry follow
/// at `ceil(log2(...))` bits, MSB first, then zero pad to a byte. The all-ones mapping
/// value is silence, which an OpusHead stores as 255.
///
/// gstreamer sizes each field with `g_bit_storage(n)`, one bit wider than the draft
/// whenever `n` is a power of two. Those descriptors fail the trailing or pad check and
/// are refused. Retrying with gstreamer's widths could misread a descriptor written to
/// the draft, so there is no fallback.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "channel counts are encoded in at most eight bits and their sum needs nine"
)]
fn explicit_layout(data: &[u8]) -> Result<OpusConfig> {
	use bitstream_io::BitRead;

	let (&channel_count, rest) = data.split_first().context("truncated Opus channel configuration")?;
	let (&family, rest) = rest.split_first().context("truncated Opus channel configuration")?;
	ensure!(channel_count > 0, "Opus channel_count is zero");
	if family == 0 {
		ensure!(
			rest.is_empty(),
			"trailing bytes after a family 0 Opus channel configuration"
		);
		ensure!(
			(1..=2).contains(&channel_count),
			"channel mapping family 0 does not allow {channel_count} channels"
		);
		return Ok(OpusConfig::plain(u32::from(channel_count)));
	}

	let mut bits = bitstream_io::BitReader::endian(rest, bitstream_io::BigEndian);
	let stream_count = read_bits(&mut bits, ceil_log2(u32::from(channel_count)))? + 1;
	ensure!(
		stream_count <= u32::from(channel_count),
		"Opus stream_count {stream_count} exceeds channel_count {channel_count}"
	);
	let coupled = read_bits(&mut bits, ceil_log2(stream_count + 1))?;
	ensure!(
		coupled <= stream_count,
		"Opus coupled_stream_count {coupled} exceeds stream_count {stream_count}"
	);
	let decoded = stream_count + coupled;
	ensure!(
		decoded <= 255,
		"Opus channel configuration has {decoded} coded channels"
	);
	let width = ceil_log2(decoded + 1);
	let silence = (1u32 << width) - 1;
	let mut table = Vec::with_capacity(channel_count as usize);
	for _ in 0..channel_count {
		let entry = read_bits(&mut bits, width)?;
		table.push(if entry == silence { 255 } else { entry as u8 });
	}
	while !bits.byte_aligned() {
		let reserved = read_bits(&mut bits, 1)?;
		ensure!(reserved == 0, "nonzero reserved bits in Opus channel configuration");
	}
	ensure!(
		bits.into_reader().is_empty(),
		"trailing bytes in Opus channel configuration"
	);

	mapped(
		u32::from(channel_count),
		family,
		stream_count as u8,
		coupled as u8,
		&table,
	)
}

/// `ceil(log2(n))` for `n >= 1`. `ceil(log2(1))` is 0, a zero-width field.
#[expect(clippy::arithmetic_side_effects, reason = "the bit count is at most 32")]
fn ceil_log2(n: u32) -> u8 {
	debug_assert!(n >= 1);
	(u32::BITS - (n - 1).leading_zeros()) as u8
}

/// Read an `n`-bit field, MSB-first, from the bit-packed tail of an explicit Opus channel
/// configuration. A zero-width field reads 0.
fn read_bits(bits: &mut impl bitstream_io::BitRead, n: u8) -> Result<u32> {
	bits.read_var(n.into())
		.map_err(|_| malformed!("truncated Opus channel configuration"))
}

/// Validate the complete PES before exposing any of its declared Opus units.
pub fn opus_packets(mut data: &[u8]) -> Result<Vec<&[u8]>> {
	let mut packets = Vec::new();
	while !data.is_empty() {
		let (header_len, size) = parse_opus_control_header(data)?;
		let end = header_len.checked_add(size).context("Opus size overflow")?;
		let packet = data
			.get(header_len..end)
			.context("Opus access unit exceeds PES payload")?;
		packets.push(packet);
		data = data.get(end..).context("Opus access unit exceeds PES payload")?;
	}
	Ok(packets)
}

/// Parse one Opus-in-TS access-unit control header, returning `(header_len, payload_size)`.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "two sync bytes are required first and the checked cursor skips at most 260 optional bytes"
)]
pub fn parse_opus_control_header(data: &[u8]) -> Result<(usize, usize)> {
	ensure!(data.len() >= 2, "Opus control header truncated");
	// 11-bit 0x3FF sync: byte 0 == 0x7F and the top 3 bits of byte 1 == 0b111.
	ensure!(
		data[0] == 0x7f && (data[1] & 0xe0) == 0xe0,
		"invalid Opus control header sync (0x{:02x}{:02x})",
		data[0],
		data[1]
	);
	let start_trim = (data[1] & 0x10) != 0;
	let end_trim = (data[1] & 0x08) != 0;
	let control_ext = (data[1] & 0x04) != 0;

	let mut pos = 2;
	// au_size: sum a run of 0xFF bytes plus the final byte < 0xFF.
	let mut size = 0usize;
	loop {
		let b = *data.get(pos).context("Opus au_size truncated")?;
		pos += 1;
		size = size.checked_add(b as usize).context("Opus size overflow")?;
		if b != 0xff {
			break;
		}
	}
	// Each trim field is 16 bits; the control extension is a length byte plus that many bytes.
	if start_trim {
		pos += 2;
	}
	if end_trim {
		pos += 2;
	}
	if control_ext {
		let len = *data.get(pos).context("Opus control extension truncated")? as usize;
		pos += 1 + len;
	}
	ensure!(pos <= data.len(), "Opus control header exceeds payload");
	Ok((pos, size))
}
/// The two PMT descriptors for an Opus elementary stream: the `Opus` registration
/// descriptor (which sets the codec) and the DVB extension descriptor 0x80 carrying
/// the channel configuration. ffmpeg's demuxer requires both to recognize the stream.
///
/// `channel_config_code` is already a plain code. 1 is mono,
/// 2 is stereo, and 3..=8 is the Vorbis family 1 mapping for that many channels.
pub fn opus_descriptors(channel_config_code: u8) -> Vec<Descriptor> {
	vec![
		registration(b"Opus"),
		Descriptor {
			tag: 0x7f,
			// extension_descriptor_tag 0x80, then the plain channel_config_code.
			data: Bytes::copy_from_slice(&[0x80, channel_config_code]),
		},
	]
}

/// A registration descriptor (tag 0x05) naming the format identifier.
pub fn registration(format: &'static [u8; 4]) -> Descriptor {
	Descriptor {
		tag: 0x05,
		data: Bytes::from_static(format),
	}
}
/// Wrap a raw Opus packet in the Opus-in-TS access-unit control header, producing one
/// PES access unit. Emits the 11-bit `0x3FF` sync (no trim, no control extension), then
/// the `0xFF`-run `au_size`, then the packet.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "slice lengths fit isize and each 255-byte run is subtracted only when present"
)]
pub fn opus_es_payload(packet: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(packet.len() + 4);
	// Sync 0x3FF over 11 bits: all of byte 0 (0x7F) plus the top 3 bits of byte 1. The
	// low 5 bits of byte 1 are the start-trim/end-trim/control-extension flags, all clear.
	out.push(0x7f);
	out.push(0xe0);
	// au_size: a run of 0xFF bytes summing toward the size, then a final byte < 0xFF. A
	// size that is an exact multiple of 255 still emits a terminating 0x00 byte.
	let mut n = packet.len();
	loop {
		out.push(n.min(255) as u8);
		if n < 255 {
			break;
		}
		n -= 255;
	}
	out.extend_from_slice(packet);
	out
}

#[cfg(test)]
mod test;
