// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Types for dealing with SPA formats.

use std::ops::Range;

/// Different media types
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct MediaType(pub crate::spa::sys::spa_media_type);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl MediaType {
	/// Unspecified media type.
	pub const Unknown: Self = Self(crate::spa::sys::SPA_MEDIA_TYPE_unknown);
	/// Audio samples or packets.
	pub const Audio: Self = Self(crate::spa::sys::SPA_MEDIA_TYPE_audio);
	/// Video frames or packets.
	pub const Video: Self = Self(crate::spa::sys::SPA_MEDIA_TYPE_video);
	/// Still images.
	pub const Image: Self = Self(crate::spa::sys::SPA_MEDIA_TYPE_image);
	/// Binary data.
	pub const Binary: Self = Self(crate::spa::sys::SPA_MEDIA_TYPE_binary);
	/// Timed stream data.
	pub const Stream: Self = Self(crate::spa::sys::SPA_MEDIA_TYPE_stream);
	/// Application-specific data.
	pub const Application: Self = Self(crate::spa::sys::SPA_MEDIA_TYPE_application);

	/// Obtain a [`MediaType`] from a raw `spa_media_type` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_media_type) -> Self {
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_media_type`] representing this `MediaType`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_media_type {
		self.0
	}
}

/// Different media sub-types
#[derive(Debug, PartialEq, PartialOrd, Eq, Clone, Copy)]
pub struct MediaSubtype(pub crate::spa::sys::spa_media_subtype);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl MediaSubtype {
	/// Unspecified encoding.
	pub const Unknown: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_unknown);
	/// Uncompressed media in the negotiated sample or pixel layout.
	pub const Raw: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_raw);
	/// Graph processing format for the negotiated media type.
	pub const Dsp: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_dsp);
	/// S/PDIF
	pub const Iec958: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_iec958);
	/// Direct Stream Digital audio.
	pub const Dsd: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_dsd);

	/// MPEG Layer III audio.
	pub const Mp3: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_mp3);
	/// Advanced Audio Coding.
	pub const Aac: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_aac);
	/// Vorbis audio.
	pub const Vorbis: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_vorbis);
	/// Windows Media Audio.
	pub const Wma: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_wma);
	/// RealAudio.
	pub const Ra: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_ra);
	/// Bluetooth subband audio.
	pub const Sbc: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_sbc);
	/// Adaptive differential PCM audio.
	pub const Adpcm: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_adpcm);
	/// G.723 speech.
	pub const G723: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_g723);
	/// G.726 speech.
	pub const G726: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_g726);
	/// G.729 speech.
	pub const G729: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_g729);
	/// Adaptive Multi-Rate speech.
	pub const Amr: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_amr);
	/// GSM speech.
	pub const Gsm: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_gsm);

	/// Apple Lossless audio.
	pub const Alac: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_alac);

	/// Free Lossless Audio Codec.
	pub const Flac: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_flac);

	/// Monkey’s Audio.
	pub const Ape: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_ape);

	/// Opus audio.
	pub const Opus: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_opus);

	/// H.264/AVC video.
	pub const H264: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_h264);
	/// Motion JPEG video.
	pub const Mjpg: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_mjpg);
	/// DV video.
	pub const Dv: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_dv);
	/// MPEG transport stream.
	pub const Mpegts: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_mpegts);
	/// H.263 video.
	pub const H263: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_h263);
	/// MPEG-1 video.
	pub const Mpeg1: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_mpeg1);
	/// MPEG-2 video.
	pub const Mpeg2: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_mpeg2);
	/// MPEG-4 video.
	pub const Mpeg4: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_mpeg4);
	/// Xvid video.
	pub const Xvid: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_xvid);
	/// VC-1 video.
	pub const Vc1: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_vc1);
	/// VP8 video.
	pub const Vp8: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_vp8);
	/// VP9 video.
	pub const Vp9: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_vp9);
	/// Raw Bayer sensor mosaic.
	pub const Bayer: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_bayer);

	/// JPEG still image.
	pub const Jpeg: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_jpeg);

	/// MIDI events.
	pub const Midi: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_midi);

	/// control stream, data contains spa_pod_sequence with control info.
	pub const Control: Self = Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_control);

	const AUDIO_RANGE: Range<Self> = Self::Mp3..Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_START_Video);
	const VIDEO_RANGE: Range<Self> = Self::H264..Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_START_Image);
	const IMAGE_RANGE: Range<Self> = Self::Jpeg..Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_START_Binary);
	const BINARY_RANGE: Range<Self> =
		Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_START_Binary)..Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_START_Stream);
	const STREAM_RANGE: Range<Self> = Self::Midi..Self(crate::spa::sys::SPA_MEDIA_SUBTYPE_START_Application);
	const APPLICATION_RANGE: Range<Self> = Self::Control..Self(crate::spa::sys::spa_media_subtype::MAX);

	/// Whether this ID lies in the audio-specific subtype range.
	pub fn is_audio(&self) -> bool {
		Self::AUDIO_RANGE.contains(self)
	}

	/// Whether this ID lies in the video-specific subtype range.
	pub fn is_video(&self) -> bool {
		Self::VIDEO_RANGE.contains(self)
	}

	/// Whether this ID lies in the image-specific subtype range.
	pub fn is_image(&self) -> bool {
		Self::IMAGE_RANGE.contains(self)
	}

	/// Whether this ID lies in the binary-specific subtype range.
	pub fn is_binary(&self) -> bool {
		Self::BINARY_RANGE.contains(self)
	}

	/// Whether this ID lies in the stream-specific subtype range.
	pub fn is_stream(&self) -> bool {
		Self::STREAM_RANGE.contains(self)
	}

	/// Whether this ID lies in the application-specific subtype range.
	pub fn is_application(&self) -> bool {
		Self::APPLICATION_RANGE.contains(self)
	}

	/// Obtain a [`MediaSubtype`] from a raw `spa_media_subtype` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_media_subtype) -> Self {
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_media_subtype`] representing this `MediaSubtype`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_media_subtype {
		self.0
	}
}

/// Key identifying a property in an SPA format object.
#[derive(Debug, PartialEq, PartialOrd, Eq, Clone, Copy)]
pub struct FormatProperties(pub crate::spa::sys::spa_format);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl FormatProperties {
	/// media type (Id enum spa_media_type)
	pub const MediaType: Self = Self(crate::spa::sys::SPA_FORMAT_mediaType);
	/// media subtype (Id enum spa_media_subtype)
	pub const MediaSubtype: Self = Self(crate::spa::sys::SPA_FORMAT_mediaSubtype);

	/// audio format, (Id enum spa_audio_format)
	pub const AudioFormat: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_format);
	/// optional flags (Int)
	pub const AudioFlags: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_flags);
	/// sample rate in Hz (Int)
	pub const AudioRate: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_rate);
	/// number of audio channels (Int)
	pub const AudioChannels: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_channels);
	/// channel positions in sample order (array of SPA channel IDs)
	pub const AudioPosition: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_position);

	/// codec used (IEC958) (Id enum spa_audio_iec958_codec)
	pub const AudioIec958Codec: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_iec958Codec);

	/// bit order (Id enum spa_param_bitorder)
	pub const AudioBitorder: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_bitorder);
	/// Interleave bytes (Int)
	pub const AudioInterleave: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_interleave);
	/// bit rate in bits per second (Int)
	pub const AudioBitrate: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_bitrate);
	/// audio data block alignment in bytes (Int)
	pub const AudioBlockAlign: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_blockAlign);

	/// AAC stream format, (Id enum spa_audio_aac_stream_format)
	pub const AudioAacStreamFormat: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_AAC_streamFormat);

	/// WMA profile (Id enum spa_audio_wma_profile)
	pub const AudioWmaProfile: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_WMA_profile);

	/// AMR band mode (Id enum spa_audio_amr_band_mode)
	pub const AudioAmrBandMode: Self = Self(crate::spa::sys::SPA_FORMAT_AUDIO_AMR_bandMode);

	/// video format (Id enum spa_video_format)
	pub const VideoFormat: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_format);
	/// format modifier (Long), use only with DMA-BUF and omit for other buffer types
	pub const VideoModifier: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_modifier);
	/// frame size in pixels (Rectangle)
	pub const VideoSize: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_size);
	/// frame rate in frames per second (Fraction)
	pub const VideoFramerate: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_framerate);
	/// maximum frame rate in frames per second (Fraction)
	pub const VideoMaxFramerate: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_maxFramerate);
	/// number of views (Int)
	pub const VideoViews: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_views);
	/// (Id enum spa_video_interlace_mode)
	pub const VideoInterlaceMode: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_interlaceMode);
	/// pixel width divided by pixel height (Fraction)
	pub const VideoPixelAspectRatio: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_pixelAspectRatio);
	/// (Id enum spa_video_multiview_mode)
	pub const VideoMultiviewMode: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_multiviewMode);
	/// (Id enum spa_video_multiview_flags)
	pub const VideoMultiviewFlags: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_multiviewFlags);
	/// (Id enum spa_video_chroma_site)
	pub const VideoChromaSite: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_chromaSite);
	/// (Id enum spa_video_color_range)
	pub const VideoColorRange: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_colorRange);
	/// (Id enum spa_video_color_matrix)
	pub const VideoColorMatrix: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_colorMatrix);
	/// (Id enum spa_video_transfer_function)
	pub const VideoTransferFunction: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_transferFunction);
	///  (Id enum spa_video_color_primaries)
	pub const VideoColorPrimaries: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_colorPrimaries);
	/// (Int)
	pub const VideoProfile: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_profile);
	/// (Int)
	pub const VideoLevel: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_level);
	/// (Id enum spa_h264_stream_format)
	pub const VideoH264StreamFormat: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_H264_streamFormat);
	/// (Id enum spa_h264_alignment)
	pub const VideoH264Alignment: Self = Self(crate::spa::sys::SPA_FORMAT_VIDEO_H264_alignment);

	const AUDIO_RANGE: Range<Self> = Self::AudioFormat..Self(crate::spa::sys::SPA_FORMAT_START_Video);
	const VIDEO_RANGE: Range<Self> = Self::VideoFormat..Self(crate::spa::sys::SPA_FORMAT_START_Image);
	const IMAGE_RANGE: Range<Self> =
		Self(crate::spa::sys::SPA_FORMAT_START_Image)..Self(crate::spa::sys::SPA_FORMAT_START_Binary);
	const BINARY_RANGE: Range<Self> =
		Self(crate::spa::sys::SPA_FORMAT_START_Binary)..Self(crate::spa::sys::SPA_FORMAT_START_Stream);
	const STREAM_RANGE: Range<Self> =
		Self(crate::spa::sys::SPA_FORMAT_START_Stream)..Self(crate::spa::sys::SPA_FORMAT_START_Application);
	const APPLICATION_RANGE: Range<Self> =
		Self(crate::spa::sys::SPA_FORMAT_START_Application)..Self(crate::spa::sys::spa_format::MAX);

	/// Whether this ID lies in the audio-specific property range.
	pub fn is_audio(&self) -> bool {
		Self::AUDIO_RANGE.contains(self)
	}

	/// Whether this ID lies in the video-specific property range.
	pub fn is_video(&self) -> bool {
		Self::VIDEO_RANGE.contains(self)
	}

	/// Whether this ID lies in the image-specific property range.
	pub fn is_image(&self) -> bool {
		Self::IMAGE_RANGE.contains(self)
	}

	/// Whether this ID lies in the binary-specific property range.
	pub fn is_binary(&self) -> bool {
		Self::BINARY_RANGE.contains(self)
	}

	/// Whether this ID lies in the stream-specific property range.
	pub fn is_stream(&self) -> bool {
		Self::STREAM_RANGE.contains(self)
	}

	/// Whether this ID lies in the application-specific property range.
	pub fn is_application(&self) -> bool {
		Self::APPLICATION_RANGE.contains(self)
	}

	/// Obtain a [`FormatProperties`] from a raw `spa_format` variant.
	pub fn from_raw(raw: crate::spa::sys::spa_format) -> Self {
		Self(raw)
	}

	/// Get the raw [`crate::spa::sys::spa_format`] representing this `FormatProperties`.
	pub fn as_raw(&self) -> crate::spa::sys::spa_format {
		self.0
	}
}
