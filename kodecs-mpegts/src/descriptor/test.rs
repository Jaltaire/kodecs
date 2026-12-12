fn opus_extension(body: &[u8]) -> Vec<super::Descriptor> {
	vec![super::Descriptor {
		tag: 0x7f,
		data: bytes::Bytes::copy_from_slice(body),
	}]
}

fn mapping(config: &super::OpusConfig) -> (u8, u8, u8, Vec<u8>) {
	let mapping = config.mapping.as_ref().expect("a channel mapping");
	(mapping.family, mapping.streams, mapping.coupled, mapping.table.to_vec())
}

/// Codes at 0x80 and above are the Opus-in-TS draft table, not a stereo guess.
/// The 6-channel 0x81 body is the descriptor gstreamer writes for family 255
/// (`[0x81, 6, 255, 160, 20, 229]`); the other bodies are hand-built from that table.
#[test]
fn opus_channel_codes_keep_their_layout() {
	let ext = |body: &[u8]| super::opus_config(&opus_extension(body));

	let missing = super::opus_config(&[]).unwrap();
	assert_eq!(missing.channels, 2);
	assert!(missing.mapping.is_none(), "no descriptor stays family 0 stereo");

	let plain = ext(&[0x80, 6]).unwrap();
	assert_eq!(plain.channels, 6);
	assert_eq!(mapping(&plain), (1, 4, 2, vec![0, 4, 1, 2, 3, 5]));

	// 0x80: two independent mono streams, not one coupled stereo stream.
	let dual = ext(&[0x80, 0x80]).unwrap();
	assert_eq!(dual.channels, 2);
	assert_eq!(mapping(&dual), (255, 2, 0, vec![0, 1]));

	// 0x82: ffmpeg's `0x80 | channels` uncoupled family 1 table.
	let uncoupled = ext(&[0x80, 0x82]).unwrap();
	assert_eq!(uncoupled.channels, 2);
	assert_eq!(mapping(&uncoupled), (1, 2, 0, vec![0, 1]));

	let wide = ext(&[0x80, 0x88]).unwrap();
	assert_eq!(wide.channels, 8);
	assert_eq!(mapping(&wide), (1, 8, 0, vec![0, 1, 2, 3, 4, 5, 6, 7]));

	// gstreamer, 6 uncoupled channels, family 255.
	let gst = ext(&[0x80, 0x81, 6, 255, 160, 20, 229]).unwrap();
	assert_eq!(gst.channels, 6);
	assert_eq!(mapping(&gst), (255, 6, 0, vec![0, 1, 2, 3, 4, 5]));

	// Hand-built 5.1 Vorbis table: streams 4, coupled 2, map {0,4,1,2,3,5}.
	let surround = ext(&[0x80, 0x81, 6, 1, 0x68, 0x42, 0x9d]).unwrap();
	assert_eq!(surround.channels, 6);
	assert_eq!(mapping(&surround), (1, 4, 2, vec![0, 4, 1, 2, 3, 5]));

	// Silence is the all-ones field (1 bit here), stored as 255 in the OpusHead.
	let silent = ext(&[0x80, 0x81, 2, 255, 0x10]).unwrap();
	assert_eq!(silent.channels, 2);
	assert_eq!(mapping(&silent), (255, 1, 0, vec![0, 255]));

	let mono = ext(&[0x80, 0x81, 1, 0]).unwrap();
	assert_eq!(mono.channels, 1);
	assert!(mono.mapping.is_none());
}

#[test]
fn a_reserved_or_unparseable_opus_channel_code_is_refused() {
	let err = |body: &[u8]| {
		super::opus_config(&opus_extension(body))
			.expect_err("this code must not import")
			.to_string()
	};

	for code in [0x09_u8, 0x7f, 0x89, 0xff] {
		let message = err(&[0x80, code]);
		assert!(message.contains("reserved"), "{code:#04x}: {message}");
	}
	assert!(err(&[0x80]).contains("no channel_config_code"));
	assert!(err(&[0x80, 0x81]).contains("truncated"));
	assert!(err(&[0x80, 0x81, 0, 1]).contains("channel_count is zero"));
	assert!(err(&[0x80, 0x81, 3, 0]).contains("family 0"));
	assert!(err(&[0x80, 0x81, 2, 0, 0]).contains("trailing"));
	assert!(err(&[0x80, 0x82, 0]).contains("trailing"));
	// Nonzero pad bits on the silence layout above (0x10 with the pad set).
	assert!(err(&[0x80, 0x81, 2, 255, 0x1f]).contains("reserved bits"));
	// Mapping index 2 with only two coded channels, and not the silence value.
	assert!(err(&[0x80, 0x81, 2, 255, 0x84]).contains("mapping"));
	// gstreamer's 4 uncoupled channels: `g_bit_storage` widths at a power of two.
	assert!(err(&[0x80, 0x81, 4, 255, 0x60, 0x14, 0xc0]).contains("trailing"));
}

#[test]
fn opus_sizes_and_dvb_registration_round_trip() {
	for size in [1, 254, 255, 256, 510] {
		let packet = vec![0xaa; size];
		let bytes = super::opus_es_payload(&packet);
		assert_eq!(super::opus_packets(&bytes).unwrap(), [packet.as_slice()]);
		assert!(super::opus_packets(&bytes[..bytes.len() - 1]).is_err());
	}
	let descriptors = super::opus_descriptors(6);
	assert!(super::registered(&descriptors, b"Opus"));
	assert_eq!(super::opus_config(&descriptors).unwrap().channels, 6);
	for (tag, codec) in [(0x6a, super::Dolby::Ac3), (0x7a, super::Dolby::Eac3)] {
		assert_eq!(
			super::dvb_dolby(&[super::Descriptor {
				tag,
				data: bytes::Bytes::new()
			}]),
			Some(codec)
		);
	}
}
