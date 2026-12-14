//! The Opus encoder, from libopus 1.6.1's src/opus_encoder.c: mode, bandwidth, and channel
//! decisions over the SILK and CELT encoders, with tonality analysis steering them.
//! Copyright (c) 2010-2011 Xiph.Org Foundation, Skype Limited.
//!
//! Only what [`Encoder`]'s settings reach: variable bitrate at libopus's default complexity,
//! without in-band FEC, forced modes, bandwidths, or channels, surround masking, or DRED.

mod analysis;
#[cfg(feature = "internals")]
pub(crate) mod internals;
mod mlp;
mod mlp_data;
mod repacketizer;

use analysis::{Info, Tonality};
use repacketizer::Repacketizer;

use super::Error;
use super::celt::math::{max, min, sqrt};
use super::celt::{self, Bitrate, SilkInfo, WINDOW, exp2};
use super::config::{Bandwidth, Mode, SampleRate};
use super::range;
use super::silk::encoder::{self as silk, Prefill, SignalType};
use super::silk::fixed::{lin2log, log2lin, smlawb, smulbb, smulww};

/// What an [`Encoder`] tunes for, fixed when it is created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Application {
	/// Speech intelligibility.
	Voip,
	/// Faithfulness to the input, for music and mixed content.
	Audio,
}

/// A hint about the input, which biases the encoder's mode decisions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Signal {
	/// No hint: the encoder classifies the input itself.
	#[default]
	Auto,
	/// The input is mostly speech.
	Voice,
	/// The input is mostly music.
	Music,
}

/// libopus's default complexity, which no setting here changes.
const COMPLEXITY: i32 = 9;
/// The float input's resolution: the float API's `MAX_ENCODING_DEPTH`.
const LSB_DEPTH: u32 = 24;
/// The 16-bit input's resolution, which `opus_encode` passes in place of [`LSB_DEPTH`].
const I16_LSB_DEPTH: u32 = 16;
/// The most bytes one frame's packet takes.
const MAX_PACKET: usize = 1276;
/// The most samples per channel of delay the encoder buffers, 10 ms at 48 kHz.
const MAX_ENCODER_BUFFER: usize = 480;
/// 25 dB, as a power ratio.
const PSEUDO_SNR_THRESHOLD: f32 = 316.23;
const DTX_ACTIVITY_THRESHOLD: f32 = 0.1;
const NB_SPEECH_FRAMES_BEFORE_DTX: i32 = 10;
const MAX_CONSECUTIVE_DTX: i32 = 20;
const VARIABLE_HP_MIN_CUTOFF_HZ: i32 = 60;
/// `SILK_FIX_CONST(VARIABLE_HP_SMTH_COEF2, 16)`.
const VARIABLE_HP_SMTH_COEF2_Q16: i32 = 983;
/// Keeps filter states out of the denormal range.
const VERY_SMALL: f32 = 1e-30;
const EPSILON: f32 = 1e-15;
/// The CELT window's overlap at 48 kHz.
const OVERLAP: usize = 120;
/// The most interleaved samples of one coded frame, 60 ms at 48 kHz, after 4 ms of delay.
const MAX_FRAME_BUF: usize = 2 * (2880 + 192);

/// Bitrate thresholds between bandwidths from medium band up, each with its hysteresis.
type BandwidthThresholds = [i32; 8];
const VOICE_BANDWIDTH_THRESHOLDS: BandwidthThresholds = [9000, 700, 9000, 700, 13500, 1000, 14000, 2000];
const MUSIC_BANDWIDTH_THRESHOLDS: BandwidthThresholds = [9000, 700, 9000, 700, 11000, 1000, 12000, 2000];
/// Bitrates above which stereo is coded as such.
const STEREO_VOICE_THRESHOLD: i32 = 19000;
const STEREO_MUSIC_THRESHOLD: i32 = 17000;
/// Bitrates above which CELT alone codes: mono voice and music, then stereo.
const MODE_THRESHOLDS: [[i32; 2]; 2] = [[64000, 10000], [44000, 10000]];

const BANDWIDTHS: [Bandwidth; 5] = [
	Bandwidth::Narrow,
	Bandwidth::Medium,
	Bandwidth::Wide,
	Bandwidth::SuperWide,
	Bandwidth::Full,
];

/// A bandwidth's rank, from narrowband's 0 to fullband's 4.
fn rank(bandwidth: Bandwidth) -> usize {
	match bandwidth {
		Bandwidth::Narrow => 0,
		Bandwidth::Medium => 1,
		Bandwidth::Wide => 2,
		Bandwidth::SuperWide => 3,
		Bandwidth::Full => 4,
	}
}

/// `StereoWidthState`.
#[derive(Clone, Copy, Debug, Default)]
struct StereoWidth {
	xx: f32,
	xy: f32,
	yy: f32,
	smoothed_width: f32,
	max_follower: f32,
}

/// Everything a reset clears: `OpusEncoder` from `stream_channels` on.
#[derive(Clone, Debug)]
struct State {
	stream_channels: usize,
	hybrid_stereo_width_q14: i32,
	variable_hp_smth2_q15: i32,
	prev_hb_gain: f32,
	hp_mem: [f32; 4],
	mode: Mode,
	prev_mode: Option<Mode>,
	prev_channels: usize,
	prev_framesize: usize,
	bandwidth: Bandwidth,
	/// The bandwidth chosen from the rate, before any other limit.
	auto_bandwidth: Option<Bandwidth>,
	silk_bw_switch: bool,
	first: bool,
	width: StereoWidth,
	detected_bandwidth: Option<Bandwidth>,
	nb_no_activity_ms_q1: i32,
	peak_signal_energy: f32,
	/// The frame being coded is not a packet's last.
	nonfinal_frame: bool,
	/// The last frame's range coder state, or 0 when it coded nothing for the decoder to check.
	final_range: u32,
	/// The input's last 10 ms, interleaved.
	delay_buffer: [f32; MAX_ENCODER_BUFFER * 2],
}

impl State {
	fn new(channels: usize) -> Self {
		Self {
			stream_channels: channels,
			hybrid_stereo_width_q14: 1 << 14,
			variable_hp_smth2_q15: lin2log(VARIABLE_HP_MIN_CUTOFF_HZ) << 8,
			prev_hb_gain: 1.0,
			hp_mem: [0.0; 4],
			mode: Mode::Hybrid,
			prev_mode: None,
			prev_channels: 0,
			prev_framesize: 0,
			bandwidth: Bandwidth::Full,
			auto_bandwidth: None,
			silk_bw_switch: false,
			first: true,
			width: StereoWidth::default(),
			detected_bandwidth: None,
			nb_no_activity_ms_q1: 0,
			peak_signal_energy: 0.0,
			nonfinal_frame: false,
			final_range: 0,
			delay_buffer: [0.0; MAX_ENCODER_BUFFER * 2],
		}
	}
}

/// A mono or stereo Opus encoder.
pub struct Encoder {
	application: Application,
	channels: usize,
	/// The input rate in Hz.
	fs: i32,
	use_dtx: bool,
	signal: Signal,
	/// `None` picks a bitrate from the rate and channels.
	user_bitrate: Option<i32>,
	/// The bitrate the current packet targets.
	bitrate_bps: i32,
	/// The tonality analysis's percent chance of speech, kept over silence.
	voice_ratio: Option<i32>,
	silk_mode: silk::Control,
	analysis: Tonality,
	silk: silk::Encoder,
	celt: celt::Encoder,
	state: State,
	/// 16-bit input converted to float, kept so encoding does not allocate once warm.
	input: Vec<f32>,
}

impl Encoder {
	/// Encode `channels` (1 or 2) interleaved at `sample_rate`, which is 8, 12,
	/// 16, 24, or 48 kHz.
	pub fn new(sample_rate: u32, channels: u8, application: Application) -> Result<Self, Error> {
		let rate = SampleRate::try_from(sample_rate)?;
		let channels = usize::from(channels);
		if !(1..=2).contains(&channels) {
			return Err(Error::BadArg);
		}
		let fs = sample_rate as i32;
		let mut celt = celt::Encoder::new(rate, channels)?;
		celt.set_complexity(COMPLEXITY as usize);
		Ok(Self {
			application,
			channels,
			fs,
			use_dtx: false,
			signal: Signal::Auto,
			user_bitrate: None,
			bitrate_bps: 3000 + fs * channels as i32,
			voice_ratio: None,
			silk_mode: silk::Control {
				api_channels: channels,
				internal_channels: channels,
				api_sample_rate: fs,
				max_internal_sample_rate: 16000,
				min_internal_sample_rate: 8000,
				desired_internal_sample_rate: 16000,
				payload_size_ms: 20,
				bit_rate: 25000,
				complexity: COMPLEXITY,
				..silk::Control::default()
			},
			analysis: Tonality::new(fs),
			silk: silk::Encoder::new(channels),
			celt,
			state: State::new(channels),
			input: Vec::new(),
		})
	}

	/// The target bitrate in bits per second.
	pub fn bitrate(&self) -> Result<u32, Error> {
		Ok(self.user_bitrate_to_bitrate(self.state.prev_framesize, MAX_PACKET) as u32)
	}

	/// Target `bitrate` bits per second, clamped to what the configuration can code,
	/// 500 to 750,000 per channel. Zero and values past `i32::MAX`, which libopus cannot take,
	/// are errors.
	pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
		if bitrate == 0 || i32::try_from(bitrate).is_err() {
			return Err(Error::BadArg);
		}
		let max = 750_000 * self.channels as u32;
		self.user_bitrate = Some(bitrate.clamp(500, max) as i32);
		Ok(())
	}

	/// Hint what the input is.
	pub fn set_signal(&mut self, signal: Signal) -> Result<(), Error> {
		self.signal = signal;
		Ok(())
	}

	/// Turn discontinuous transmission on or off: when on, silence codes as
	/// occasional keep-alive packets instead of full frames.
	pub fn set_dtx(&mut self, dtx: bool) -> Result<(), Error> {
		self.use_dtx = dtx;
		Ok(())
	}

	/// Whether the last packet encoded was discontinuous transmission.
	pub fn in_dtx(&self) -> Result<bool, Error> {
		Ok(
			if self.silk_mode.use_dtx && matches!(self.state.prev_mode, Some(Mode::Silk | Mode::Hybrid)) {
				self.silk.in_dtx()
			} else {
				self.use_dtx && self.state.nb_no_activity_ms_q1 >= NB_SPEECH_FRAMES_BEFORE_DTX * 20 * 2
			},
		)
	}

	/// The range coder's state after the last packet, as `OPUS_GET_FINAL_RANGE` reports it: a
	/// decoder's [`Decoder::final_range`](crate::Decoder::final_range) after that packet matches.
	/// 0 when the packet carries no coded frame, such as under DTX.
	pub fn final_range(&self) -> u32 {
		self.state.final_range
	}

	/// Samples per channel the encoder delays its input by, at its sample rate.
	pub fn lookahead(&self) -> Result<usize, Error> {
		Ok((self.fs / 400 + self.delay_compensation()) as usize)
	}

	/// Forget all history, as if newly created, keeping every setting.
	pub fn reset(&mut self) -> Result<(), Error> {
		self.analysis.reset();
		self.celt.reset();
		self.silk = silk::Encoder::new(self.channels);
		self.state = State::new(self.channels);
		Ok(())
	}

	/// Encode one frame of interleaved `pcm` into `packet`, returning the packet's length.
	///
	/// The frame is `pcm.len()` divided by the channel count, and must be 2.5, 5,
	/// 10, 20, 40, 60, 80, 100, or 120 ms long. A packet never exceeds 1275 bytes per frame.
	pub fn encode_float(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error> {
		let frame_size = self.frame_size(pcm.len())?;
		self.encode_native(pcm, frame_size, packet, LSB_DEPTH)
	}

	/// Encode one frame of interleaved 16-bit `pcm` into `packet`, returning the packet's
	/// length, as `opus_encode` does.
	///
	/// The samples code as [`Self::encode_float`] codes each one divided by 32768, except that
	/// the encoder takes them to hold 16 bits of resolution rather than 24, which lowers the
	/// noise floor its analysis assumes and the level it treats as digital silence. The frame
	/// sizes are those [`Self::encode_float`] takes.
	pub fn encode(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error> {
		let frame_size = self.frame_size(pcm.len())?;
		let mut input = std::mem::take(&mut self.input);
		input.clear();
		input.extend(pcm.iter().map(|&sample| f32::from(sample) * (1.0 / 32768.0)));
		let result = self.encode_native(&input, frame_size, packet, I16_LSB_DEPTH);
		self.input = input;
		result
	}

	/// The samples per channel in a frame of `len` interleaved samples, or [`Error::BadArg`]
	/// when that is not a duration Opus codes: 2.5, 5, 10, 20, 40, 60, 80, 100, or 120 ms.
	fn frame_size(&self, len: usize) -> Result<usize, Error> {
		if !len.is_multiple_of(self.channels) {
			return Err(Error::BadArg);
		}
		let frame_size = len / self.channels;
		// Every rate divides by 400, so these are exact, and nothing multiplies the caller's length.
		let fs = self.fs as usize;
		let valid = [1, 2, 4, 8, 16, 24, 32, 40, 48]
			.iter()
			.any(|&n| n * fs / 400 == frame_size);
		if !valid {
			return Err(Error::BadArg);
		}
		Ok(frame_size)
	}

	/// `delay_compensation`: 4 ms, 2.5 for SILK's look-ahead and 1.5 for its resamplers
	/// and stereo prediction.
	fn delay_compensation(&self) -> i32 {
		self.fs / 250
	}

	/// `encoder_buffer`: 10 ms.
	fn encoder_buffer(&self) -> usize {
		self.fs as usize / 100
	}

	fn user_bitrate_to_bitrate(&self, frame_size: usize, max_data_bytes: usize) -> i32 {
		let frame_size = if frame_size == 0 {
			self.fs as usize / 400
		} else {
			frame_size
		};
		let max_bitrate = bits_to_bitrate(max_data_bytes as i32 * 8, self.fs, frame_size);
		let user_bitrate = self
			.user_bitrate
			.unwrap_or(60 * self.fs / frame_size as i32 + self.fs * self.channels as i32);
		user_bitrate.min(max_bitrate)
	}

	/// `opus_encode_native`.
	fn encode_native(
		&mut self,
		pcm: &[f32],
		frame_size: usize,
		data: &mut [u8],
		lsb_depth: u32,
	) -> Result<usize, Error> {
		let out_data_bytes = data.len();
		let max_data_bytes = out_data_bytes.min(MAX_PACKET * 6);
		let fs = self.fs;
		let channels = self.channels;
		self.state.final_range = 0;
		if max_data_bytes == 0 {
			return Err(Error::BadArg);
		}
		// 100 ms does not fit one byte.
		if max_data_bytes == 1 && fs as usize == frame_size * 10 {
			return Err(Error::BufferTooSmall);
		}

		let mut is_silence = is_digital_silence(pcm, lsb_depth);
		let mut analysis_info = Info::default();
		let mut analysis_read_bak = None;
		if COMPLEXITY >= 7 && (16000..=48000).contains(&fs) {
			analysis_read_bak = Some(self.analysis.read_position());
			analysis_info = self
				.analysis
				.run(pcm, frame_size, frame_size, 0, -2, channels, fs, lsb_depth as i32);
		} else if self.analysis.initialized() {
			self.analysis.reset();
		}

		// Keep the voice ratio over silence, from the last frame that had signal.
		if !is_silence {
			self.voice_ratio = None;
		}
		self.state.detected_bandwidth = None;
		if analysis_info.valid {
			if self.signal == Signal::Auto {
				let prob = match self.state.prev_mode {
					None => analysis_info.music_prob,
					Some(Mode::Celt) => analysis_info.music_prob_max,
					Some(_) => analysis_info.music_prob_min,
				};
				self.voice_ratio = Some((0.5 + f64::from(100.0 * (1.0 - prob))).floor() as i32);
			}
			self.state.detected_bandwidth = Some(match analysis_info.bandwidth {
				..=12 => Bandwidth::Narrow,
				13..=14 => Bandwidth::Medium,
				15..=16 => Bandwidth::Wide,
				17..=18 => Bandwidth::SuperWide,
				_ => Bandwidth::Full,
			});
		}

		if (!analysis_info.valid || analysis_info.activity_probability > DTX_ACTIVITY_THRESHOLD) && !is_silence {
			// Unlike libopus 1.6.1, a non-finite energy (infinite samples, or finite ones whose squares
			// overflow) never reaches the peak, where it would mark every later frame inactive until reset.
			let energy = compute_frame_energy(pcm);

			if energy.is_finite() {
				self.state.peak_signal_energy = max(0.999 * self.state.peak_signal_energy, energy);
			}
		}
		let stereo_width = if channels == 2 {
			compute_stereo_width(pcm, frame_size, fs, &mut self.state.width)
		} else {
			0.0
		};
		self.bitrate_bps = self.user_bitrate_to_bitrate(frame_size, max_data_bytes);

		let mut frame_rate = fs / frame_size as i32;
		if max_data_bytes < 3
			|| self.bitrate_bps < 3 * frame_rate * 8
			|| (frame_rate < 50 && (max_data_bytes as i32 * frame_rate < 300 || self.bitrate_bps < 2400))
		{
			// Too little room to code anything useful: emit a packet the decoder conceals.
			let mut tocmode = self.state.mode;
			let mut bw = self.state.bandwidth;
			let mut packet_code = 0;
			let mut num_multiframes = 0;
			if frame_rate > 100 {
				tocmode = Mode::Celt;
			}
			// 40 ms as two 20 ms frames.
			if frame_rate == 25 && tocmode != Mode::Silk {
				frame_rate = 50;
				packet_code = 1;
			}
			// 60 ms and longer: one 60 ms frame, two 40 ms frames, or two 60 ms frames.
			if frame_rate <= 16 {
				if out_data_bytes == 1 || (tocmode == Mode::Silk && frame_rate != 10) {
					tocmode = Mode::Silk;
					packet_code = u8::from(frame_rate <= 12);
					frame_rate = if frame_rate == 12 { 25 } else { 16 };
				} else {
					num_multiframes = 50 / frame_rate;
					frame_rate = 50;
					packet_code = 3;
				}
			}
			if tocmode == Mode::Silk && bw > Bandwidth::Wide {
				bw = Bandwidth::Wide;
			} else if tocmode == Mode::Celt && bw == Bandwidth::Medium {
				bw = Bandwidth::Narrow;
			} else if tocmode == Mode::Hybrid && bw <= Bandwidth::SuperWide {
				bw = Bandwidth::SuperWide;
			}
			data[0] = gen_toc(tocmode, frame_rate, bw, self.state.stream_channels) | packet_code;
			if packet_code == 3 {
				data[1] = num_multiframes as u8;
			}
			return Ok(if packet_code <= 1 { 1 } else { 2 });
		}
		let max_rate = bits_to_bitrate(max_data_bytes as i32 * 8, fs, frame_size);

		// The equivalent 20 ms rate, for mode, channel, and bandwidth decisions.
		let mut equiv_rate = compute_equiv_rate(self.bitrate_bps, channels, fs / frame_size as i32);

		let voice_est = match (self.signal, self.voice_ratio) {
			(Signal::Voice, _) => 127,
			(Signal::Music, _) => 0,
			(Signal::Auto, Some(ratio)) => {
				let est = (ratio * 327) >> 8;
				// Never more than 90% sure of speech for audio.
				if self.application == Application::Audio {
					est.min(115)
				} else {
					est
				}
			}
			(Signal::Auto, None) if self.application == Application::Voip => 115,
			(Signal::Auto, None) => 48,
		};

		if channels == 2 {
			let mut stereo_threshold = STEREO_MUSIC_THRESHOLD
				+ ((voice_est * voice_est * (STEREO_VOICE_THRESHOLD - STEREO_MUSIC_THRESHOLD)) >> 14);
			if self.state.stream_channels == 2 {
				stereo_threshold -= 1000;
			} else {
				stereo_threshold += 1000;
			}
			self.state.stream_channels = if equiv_rate > stereo_threshold { 2 } else { 1 };
		} else {
			self.state.stream_channels = channels;
		}
		let stream_channels = self.state.stream_channels;
		equiv_rate = compute_equiv_rate(self.bitrate_bps, stream_channels, fs / frame_size as i32);

		// SILK's DTX, when the Opus layer's cannot run: without analysis, or over silence.
		self.silk_mode.use_dtx = self.use_dtx && !(analysis_info.valid || is_silence);

		let mode_voice =
			((1.0 - stereo_width) * MODE_THRESHOLDS[0][0] as f32 + stereo_width * MODE_THRESHOLDS[1][0] as f32) as i32;
		// libopus interpolates music between the stereo thresholds alone.
		let mode_music =
			((1.0 - stereo_width) * MODE_THRESHOLDS[1][1] as f32 + stereo_width * MODE_THRESHOLDS[1][1] as f32) as i32;
		let mut threshold = mode_music + ((voice_est * voice_est * (mode_voice - mode_music)) >> 14);
		// SILK's features favor it for VoIP.
		if self.application == Application::Voip {
			threshold += 8000;
		}
		match self.state.prev_mode {
			Some(Mode::Celt) => threshold -= 4000,
			Some(_) => threshold += 4000,
			None => {}
		}
		self.state.mode = if equiv_rate >= threshold {
			Mode::Celt
		} else {
			Mode::Silk
		};
		// Voice with DTX that only SILK can do.
		if self.silk_mode.use_dtx && voice_est > 100 {
			self.state.mode = Mode::Silk;
		}
		// Below 6 kb/s of room, CELT alone.
		let min_bytes = bitrate_to_bits(if frame_rate > 50 { 9000 } else { 6000 }, fs, frame_size) / 8;
		if (max_data_bytes as i32) < min_bytes {
			self.state.mode = Mode::Celt;
		}

		// Frames under 10 ms are CELT's alone.
		if self.state.mode != Mode::Celt && (frame_size as i32) < fs / 100 {
			self.state.mode = Mode::Celt;
		}

		let mut redundancy = false;
		let mut celt_to_silk = false;
		let mut to_celt = false;
		if let Some(prev_mode) = self.state.prev_mode
			&& (self.state.mode == Mode::Celt) != (prev_mode == Mode::Celt)
		{
			redundancy = true;
			celt_to_silk = self.state.mode != Mode::Celt;
			if !celt_to_silk {
				// Switch from SILK or hybrid at 10 ms frames or longer.
				if frame_size as i32 >= fs / 100 {
					self.state.mode = prev_mode;
					to_celt = true;
				} else {
					redundancy = false;
				}
			}
		}

		// Delay a stereo to mono switch by two frames, so SILK downmixes smoothly.
		if stream_channels == 1
			&& self.state.prev_channels == 2
			&& !self.silk_mode.to_mono
			&& self.state.mode != Mode::Celt
			&& self.state.prev_mode != Some(Mode::Celt)
		{
			self.silk_mode.to_mono = true;
			self.state.stream_channels = 2;
		} else {
			self.silk_mode.to_mono = false;
		}
		let stream_channels = self.state.stream_channels;

		equiv_rate = compute_equiv_rate(self.bitrate_bps, stream_channels, fs / frame_size as i32);

		let mut prefill = Prefill::None;
		if self.state.mode != Mode::Celt && self.state.prev_mode == Some(Mode::Celt) {
			self.silk = silk::Encoder::new(channels);
			prefill = Prefill::Reset;
		}

		// Pick the bandwidth from the rate.
		if self.state.mode == Mode::Celt || self.state.first || self.silk_mode.allow_bandwidth_switch {
			// Stereo's tables equal mono's.
			let mut thresholds = [0; 8];
			for (i, t) in thresholds.iter_mut().enumerate() {
				*t = MUSIC_BANDWIDTH_THRESHOLDS[i]
					+ ((voice_est * voice_est * (VOICE_BANDWIDTH_THRESHOLDS[i] - MUSIC_BANDWIDTH_THRESHOLDS[i])) >> 14);
			}
			let mut bandwidth = rank(Bandwidth::Full);
			loop {
				let mut threshold = thresholds[2 * (bandwidth - 1)];
				let hysteresis = thresholds[2 * (bandwidth - 1) + 1];
				if !self.state.first {
					if self.state.auto_bandwidth.is_some_and(|auto| rank(auto) >= bandwidth) {
						threshold -= hysteresis;
					} else {
						threshold += hysteresis;
					}
				}
				if equiv_rate >= threshold {
					break;
				}
				bandwidth -= 1;
				if bandwidth == 0 {
					break;
				}
			}
			// Medium band is only for mode transitions.
			let mut bandwidth = BANDWIDTHS[bandwidth];
			if bandwidth == Bandwidth::Medium {
				bandwidth = Bandwidth::Wide;
			}
			self.state.bandwidth = bandwidth;
			self.state.auto_bandwidth = Some(bandwidth);
			// No super wideband or fullband until SILK has switched to wideband and turned
			// its variable low-pass filter off.
			if !self.state.first
				&& self.state.mode != Mode::Celt
				&& !self.silk_mode.in_wb_mode_without_variable_lp
				&& self.state.bandwidth > Bandwidth::Wide
			{
				self.state.bandwidth = Bandwidth::Wide;
			}
		}

		// No hybrid at rates too low for it.
		if self.state.mode != Mode::Celt && max_rate < 15000 {
			self.state.bandwidth = self.state.bandwidth.min(Bandwidth::Wide);
		}
		// Nothing above the input's Nyquist rate.
		let nyquist = match fs {
			8000 => Bandwidth::Narrow,
			12000 => Bandwidth::Medium,
			16000 => Bandwidth::Wide,
			24000 => Bandwidth::SuperWide,
			_ => Bandwidth::Full,
		};
		self.state.bandwidth = self.state.bandwidth.min(nyquist);
		if let Some(detected) = self.state.detected_bandwidth {
			// Trust the detector less where a wider band would code transparently, and keep
			// SILK and hybrid at wideband or more, where narrowing needs redundancy.
			let celt = self.state.mode == Mode::Celt;
			let per_channel = stream_channels as i32;
			let min_detected = if equiv_rate <= 18000 * per_channel && celt {
				Bandwidth::Narrow
			} else if equiv_rate <= 24000 * per_channel && celt {
				Bandwidth::Medium
			} else if equiv_rate <= 30000 * per_channel {
				Bandwidth::Wide
			} else if equiv_rate <= 44000 * per_channel {
				Bandwidth::SuperWide
			} else {
				Bandwidth::Full
			};
			let detected = detected.max(min_detected);
			self.state.detected_bandwidth = Some(detected);
			self.state.bandwidth = self.state.bandwidth.min(detected);
		}
		self.silk_mode.lbrr_coded = false;
		self.celt.set_lsb_depth(lsb_depth);

		// CELT has no medium band.
		if self.state.mode == Mode::Celt && self.state.bandwidth == Bandwidth::Medium {
			self.state.bandwidth = Bandwidth::Wide;
		}
		let curr_bandwidth = self.state.bandwidth;
		// Never switch to or from CELT alone here.
		if self.state.mode == Mode::Silk && curr_bandwidth > Bandwidth::Wide {
			self.state.mode = Mode::Hybrid;
		}
		if self.state.mode == Mode::Hybrid && curr_bandwidth <= Bandwidth::Wide {
			self.state.mode = Mode::Silk;
		}

		let fs_usize = fs as usize;
		// Frames over 60 ms, or over 20 ms outside SILK, code as several.
		if (frame_size > fs_usize / 50 && self.state.mode != Mode::Silk) || frame_size > 3 * fs_usize / 50 {
			let enc_frame_size = if self.state.mode == Mode::Silk {
				if frame_size == 2 * fs_usize / 25 {
					fs_usize / 25
				} else if frame_size == 3 * fs_usize / 25 {
					3 * fs_usize / 50
				} else {
					fs_usize / 50
				}
			} else {
				fs_usize / 50
			};
			let nb_frames = frame_size / enc_frame_size;

			// Read the analysis one frame at a time, from the first.
			if let Some(position) = analysis_read_bak {
				self.analysis.set_read_position(position);
			}

			// Worst cases: code 2 with two sizes, or code 3 VBR.
			let max_header_bytes = if nb_frames == 2 { 3 } else { 2 + (nb_frames - 1) * 2 };
			let repacketize_len = out_data_bytes;
			let max_len_sum = (nb_frames + repacketize_len).saturating_sub(max_header_bytes);
			// One frame at a time: the repacketizer copies each out.
			let mut tmp_data = [0u8; MAX_PACKET];
			let mut rp = Repacketizer::new();

			// libopus 1.6.1 also sets `force_channels` to mono here and never restores it, so one
			// delayed stereo to mono switch codes mono for good, even across a reset. Like 1.3.1,
			// we let later packets choose their channels again, one of two divergences from 1.6.1.
			let bak_to_mono = self.silk_mode.to_mono;
			if !bak_to_mono {
				self.state.prev_channels = self.state.stream_channels;
			}

			let mut tot_size = 0;
			for i in 0..nb_frames {
				self.silk_mode.to_mono = false;
				self.state.nonfinal_frame = i < nb_frames - 1;

				// Switch from SILK or hybrid to CELT only at the last frame.
				let frame_to_celt = to_celt && i == nb_frames - 1;
				let frame_redundancy = redundancy && (frame_to_celt || (!to_celt && i == 0));

				let curr_max = (bitrate_to_bits(self.bitrate_bps, fs, enc_frame_size) / 8).max(0) as usize;
				let curr_max = curr_max.min(max_len_sum / nb_frames).min(max_len_sum - tot_size);
				if analysis_read_bak.is_some() {
					analysis_info = self.analysis.get_info(enc_frame_size);
				}
				let frame_pcm = &pcm[i * channels * enc_frame_size..(i + 1) * channels * enc_frame_size];
				is_silence = is_digital_silence(frame_pcm, lsb_depth);

				// libopus offers a frame more room than its 1276 bytes when the packet has it,
				// which only lets a frame that busts its budget write further before it is
				// dropped.
				let curr_data = &mut tmp_data[..curr_max.min(MAX_PACKET)];
				let tmp_len = self
					.encode_frame(
						frame_pcm,
						enc_frame_size,
						curr_data,
						&analysis_info,
						FrameFlags {
							is_silence,
							redundancy: frame_redundancy,
							celt_to_silk,
							prefill,
							equiv_rate,
							to_celt: frame_to_celt,
						},
					)
					.map_err(|_| Error::Internal)?;
				rp.cat(&tmp_data[..tmp_len]).map_err(|_| Error::Internal)?;
				tot_size += tmp_len;
			}
			let ret = rp.out(&mut data[..repacketize_len]).map_err(|_| Error::Internal)?;
			self.silk_mode.to_mono = bak_to_mono;
			Ok(ret)
		} else {
			self.encode_frame(
				pcm,
				frame_size,
				&mut data[..max_data_bytes],
				&analysis_info,
				FrameFlags {
					is_silence,
					redundancy,
					celt_to_silk,
					prefill,
					equiv_rate,
					to_celt,
				},
			)
		}
	}

	/// `opus_encode_frame_native`: encode one frame of at most 20 ms, or 60 ms in SILK, into
	/// `data`, which is at most `MAX_PACKET` bytes long.
	fn encode_frame(
		&mut self,
		pcm: &[f32],
		frame_size: usize,
		data: &mut [u8],
		analysis_info: &Info,
		flags: FrameFlags,
	) -> Result<usize, Error> {
		let FrameFlags {
			is_silence,
			mut redundancy,
			mut celt_to_silk,
			mut prefill,
			equiv_rate,
			to_celt,
		} = flags;
		let orig_max_data_bytes = data.len();
		let max_data_bytes = orig_max_data_bytes.min(MAX_PACKET);
		self.state.final_range = 0;
		let fs = self.fs;
		let channels = self.channels;
		let stream_channels = self.state.stream_channels;
		let mut curr_bandwidth = self.state.bandwidth;
		let total_buffer = self.delay_compensation() as usize;
		let encoder_buffer = self.encoder_buffer();
		let frame_rate = fs / frame_size as i32;

		// None until a detector decides.
		let mut activity: Option<bool> = None;
		if is_silence {
			activity = Some(false);
		} else if analysis_info.valid {
			let mut active = analysis_info.activity_probability >= DTX_ACTIVITY_THRESHOLD;
			if !active {
				// Noise loud enough counts as activity.
				let noise_energy = compute_frame_energy(pcm);
				active = self.state.peak_signal_energy < PSEUDO_SNR_THRESHOLD * noise_energy;
			}
			activity = Some(active);
		} else if self.state.mode == Mode::Celt {
			let noise_energy = compute_frame_energy(pcm);
			// Peak energy boosted, as it averages more than the active frames.
			activity = Some(self.state.peak_signal_energy < PSEUDO_SNR_THRESHOLD * (0.5 * noise_energy));
		}

		// The first frame at a new SILK bandwidth.
		if self.state.silk_bw_switch {
			redundancy = true;
			celt_to_silk = true;
			self.state.silk_bw_switch = false;
			// Prefill without resetting the sample rate control.
			prefill = Prefill::KeepLowPass;
		}

		if self.state.mode == Mode::Celt {
			redundancy = false;
		}
		let mut redundancy_bytes = 0;
		if redundancy {
			redundancy_bytes =
				compute_redundancy_bytes(max_data_bytes as i32, self.bitrate_bps, frame_rate, stream_channels);
			if redundancy_bytes == 0 {
				redundancy = false;
			}
		}

		let bits_target =
			(8 * (max_data_bytes as i32 - redundancy_bytes)).min(bitrate_to_bits(self.bitrate_bps, fs, frame_size)) - 8;

		if data.is_empty() {
			return Err(Error::BufferTooSmall);
		}
		let mut enc = range::Encoder::new(&mut data[1..]);

		let mut pcm_buf = [0.0f32; MAX_FRAME_BUF];
		let pcm_buf = &mut pcm_buf[..(total_buffer + frame_size) * channels];
		let start = (encoder_buffer - total_buffer) * channels;
		pcm_buf[..total_buffer * channels]
			.copy_from_slice(&self.state.delay_buffer[start..start + total_buffer * channels]);

		let hp_freq_smth1 = if self.state.mode == Mode::Celt {
			lin2log(VARIABLE_HP_MIN_CUTOFF_HZ) << 8
		} else {
			self.silk.variable_hp_smth1_q15()
		};
		self.state.variable_hp_smth2_q15 = smlawb(
			self.state.variable_hp_smth2_q15,
			hp_freq_smth1 - self.state.variable_hp_smth2_q15,
			VARIABLE_HP_SMTH_COEF2_Q16,
		);
		// From log scale to Hz.
		let cutoff_hz = log2lin(self.state.variable_hp_smth2_q15 >> 8);

		let input = &mut pcm_buf[total_buffer * channels..];
		if self.application == Application::Voip {
			hp_cutoff(pcm, cutoff_hz, input, &mut self.state.hp_mem, channels, fs);
		} else {
			dc_reject(pcm, 3, input, &mut self.state.hp_mem, channels, fs);
		}
		// Filter out NaNs and signals large enough to cause them.
		let sum = inner_prod(input, input);
		if sum.is_nan() || sum >= 1e9 {
			input.fill(0.0);
			self.state.hp_mem = [0.0; 4];
		}

		// SILK.
		let mut hb_gain = 1.0f32;
		let mut ret = 0;
		if self.state.mode != Mode::Celt {
			let total_bit_rate = bits_to_bitrate(bits_target, fs, frame_size);
			if self.state.mode == Mode::Hybrid {
				self.silk_mode.bit_rate = compute_silk_rate_for_hybrid(
					total_bit_rate,
					curr_bandwidth,
					fs == 50 * frame_size as i32,
					stream_channels,
				);
				// Attenuate the high band more as it gets fewer bits.
				let celt_rate = total_bit_rate - self.silk_mode.bit_rate;
				hb_gain = 1.0 - exp2(-celt_rate as f32 * (1.0 / 1024.0));
			} else {
				self.silk_mode.bit_rate = total_bit_rate;
			}

			self.silk_mode.payload_size_ms = 1000 * frame_size as i32 / fs;
			self.silk_mode.api_channels = channels;
			self.silk_mode.internal_channels = stream_channels;
			self.silk_mode.desired_internal_sample_rate = match curr_bandwidth {
				Bandwidth::Narrow => 8000,
				Bandwidth::Medium => 12000,
				_ => 16000,
			};
			// No bandwidth reduction at the lowest hybrid rates.
			self.silk_mode.min_internal_sample_rate = if self.state.mode == Mode::Hybrid { 16000 } else { 8000 };
			self.silk_mode.max_internal_sample_rate = 16000;
			if self.state.mode == Mode::Silk {
				let mut effective_max_rate = bits_to_bitrate(max_data_bytes as i32 * 8, fs, frame_size);
				if frame_rate > 50 {
					effective_max_rate = effective_max_rate * 2 / 3;
				}
				if effective_max_rate < 8000 {
					self.silk_mode.max_internal_sample_rate = 12000;
					self.silk_mode.desired_internal_sample_rate =
						self.silk_mode.desired_internal_sample_rate.min(12000);
				}
				if effective_max_rate < 7000 {
					self.silk_mode.max_internal_sample_rate = 8000;
					self.silk_mode.desired_internal_sample_rate = self.silk_mode.desired_internal_sample_rate.min(8000);
				}
			}
			self.silk_mode.use_cbr = false;

			// SILK's budget, less the TOC, redundancy, and its signalling.
			self.silk_mode.max_bits = (max_data_bytes as i32 - 1) * 8;
			if redundancy && redundancy_bytes >= 2 {
				// One bit for the redundancy position, and 20 for its flag and size in hybrid.
				self.silk_mode.max_bits -= redundancy_bytes * 8 + 1;
				if self.state.mode == Mode::Hybrid {
					self.silk_mode.max_bits -= 20;
				}
			}
			if self.state.mode == Mode::Hybrid {
				// The SILK rate the whole budget would give.
				let max_bit_rate = compute_silk_rate_for_hybrid(
					self.silk_mode.max_bits * fs / frame_size as i32,
					curr_bandwidth,
					fs == 50 * frame_size as i32,
					stream_channels,
				);
				self.silk_mode.max_bits = bitrate_to_bits(max_bit_rate, fs, frame_size);
			}

			if prefill != Prefill::None {
				// Fade the prefill in, so SILK does not code a discontinuity, ending where the
				// redundant CELT frame mixes in. Only the part after the ramp is used later.
				let prefill_offset = channels * (encoder_buffer - total_buffer - fs as usize / 400);
				let quarter = fs as usize / 400;
				let faded = &mut self.state.delay_buffer[prefill_offset..prefill_offset + quarter * channels];
				gain_fade(faded, 0.0, 1.0, quarter, channels, fs);
				self.state.delay_buffer[..prefill_offset].fill(0.0);
				self.silk
					.encode(
						&mut self.silk_mode,
						&self.state.delay_buffer[..encoder_buffer * channels],
						None,
						prefill,
						activity != Some(false),
					)
					.map_err(|_| Error::Internal)?;
				// No second switch in the real encode.
				self.silk_mode.opus_can_switch = false;
			}

			let n_bytes = self
				.silk
				.encode(
					&mut self.silk_mode,
					&pcm_buf[total_buffer * channels..],
					Some(&mut enc),
					Prefill::None,
					activity != Some(false),
				)
				.map_err(|_| Error::Internal)?;

			// Signal SILK's internal bandwidth.
			if self.state.mode == Mode::Silk {
				curr_bandwidth = match self.silk_mode.internal_sample_rate {
					8000 => Bandwidth::Narrow,
					12000 => Bandwidth::Medium,
					16000 => Bandwidth::Wide,
					_ => curr_bandwidth,
				};
			}

			self.silk_mode.opus_can_switch = self.silk_mode.switch_ready && !self.state.nonfinal_frame;

			if activity.is_none() {
				activity = Some(self.silk_mode.signal_type != SignalType::Inactive);
			}
			if n_bytes == 0 {
				data[0] = gen_toc(self.state.mode, frame_rate, curr_bandwidth, stream_channels);
				return Ok(1);
			}

			if self.silk_mode.opus_can_switch {
				redundancy_bytes =
					compute_redundancy_bytes(max_data_bytes as i32, self.bitrate_bps, frame_rate, stream_channels);
				redundancy = redundancy_bytes != 0;
				celt_to_silk = false;
				self.state.silk_bw_switch = true;
			}
		}

		// CELT.
		self.celt.set_end_band(match curr_bandwidth {
			Bandwidth::Narrow => 13,
			Bandwidth::Medium | Bandwidth::Wide => 17,
			Bandwidth::SuperWide => 19,
			Bandwidth::Full => 21,
		});
		self.celt.set_stream_channels(stream_channels);
		self.celt.set_bitrate(Bitrate::Max);
		if self.state.mode != Mode::Silk {
			self.celt.set_prediction(2);
		}

		let quarter = fs as usize / 400;
		let mut tmp_prefill = [0.0f32; 2 * OVERLAP];
		let tmp_prefill = &mut tmp_prefill[..channels * quarter];
		if self.state.mode != Mode::Silk && self.state.prev_mode.is_some_and(|prev| prev != self.state.mode) {
			let start = (encoder_buffer - total_buffer - quarter) * channels;
			tmp_prefill.copy_from_slice(&self.state.delay_buffer[start..start + channels * quarter]);
		}

		let delay = &mut self.state.delay_buffer[..encoder_buffer * channels];
		if encoder_buffer > frame_size + total_buffer {
			let keep = channels * (encoder_buffer - frame_size - total_buffer);
			delay.copy_within(channels * frame_size..channels * frame_size + keep, 0);
			delay[keep..].copy_from_slice(pcm_buf);
		} else {
			let skip = (frame_size + total_buffer - encoder_buffer) * channels;
			delay.copy_from_slice(&pcm_buf[skip..skip + encoder_buffer * channels]);
		}

		// After the buffer copy, so the fades do not reach SILK.
		if self.state.prev_hb_gain < 1.0 || hb_gain < 1.0 {
			gain_fade(pcm_buf, self.state.prev_hb_gain, hb_gain, frame_size, channels, fs);
		}
		self.state.prev_hb_gain = hb_gain;
		if self.state.mode != Mode::Hybrid || stream_channels == 1 {
			self.silk_mode.stereo_width_q14 = if equiv_rate > 32000 {
				16384
			} else if equiv_rate < 16000 {
				0
			} else {
				16384 - 2048 * (32000 - equiv_rate) / (equiv_rate - 14000)
			};
		}
		if channels == 2 {
			// Narrow the stereo image at low rates.
			if self.state.hybrid_stereo_width_q14 < 1 << 14 || self.silk_mode.stereo_width_q14 < 1 << 14 {
				let g1 = self.state.hybrid_stereo_width_q14 as f32 * (1.0 / 16384.0);
				let g2 = self.silk_mode.stereo_width_q14 as f32 * (1.0 / 16384.0);
				stereo_fade(pcm_buf, g1, g2, frame_size, channels, fs);
				self.state.hybrid_stereo_width_q14 = self.silk_mode.stereo_width_q14;
			}
		}

		let hybrid_bits = if self.state.mode == Mode::Hybrid { 20 } else { 0 };
		if self.state.mode != Mode::Celt && enc.tell() as i32 + 17 + hybrid_bits <= 8 * (max_data_bytes as i32 - 1) {
			// SILK alone infers redundancy from the length.
			if self.state.mode == Mode::Hybrid {
				enc.bit_logp(redundancy, 12);
			}
			if redundancy {
				enc.bit_logp(celt_to_silk, 1);
				let max_redundancy = if self.state.mode == Mode::Hybrid {
					// Room for the redundancy length, and a few bits of CELT if possible.
					(max_data_bytes as i32 - 1) - ((enc.tell() as i32 + 8 + 3 + 7) >> 3)
				} else {
					(max_data_bytes as i32 - 1) - ((enc.tell() as i32 + 7) >> 3)
				};
				// The same rate as the rest, up to 257 bytes.
				redundancy_bytes = max_redundancy.min(redundancy_bytes);
				redundancy_bytes = 257.min(2.max(redundancy_bytes));
				if self.state.mode == Mode::Hybrid {
					enc.uint((redundancy_bytes - 2) as u32, 256);
				}
			}
		} else {
			redundancy = false;
		}

		if !redundancy {
			self.state.silk_bw_switch = false;
			redundancy_bytes = 0;
		}
		let start_band = if self.state.mode != Mode::Celt { 17 } else { 0 };
		let redundancy_bytes = redundancy_bytes as usize;

		// The range coder until CELT takes it; SILK alone finishes it here.
		let mut enc = Some(enc);
		// SILK busted its budget, so the decoder must conceal the frame.
		let mut busted = false;
		let mut nb_compr_bytes;
		// The final range is the main frame's, XOR any redundant frame's.
		let mut main_range = 0;
		let mut redundant_range = 0;
		if self.state.mode == Mode::Silk {
			let silk_enc = enc.take().expect("the range coder is still open");
			let tell = silk_enc.tell() as usize;
			ret = tell.div_ceil(8);
			busted = tell > (max_data_bytes - 1) * 8;
			main_range = silk_enc.range();
			// libopus ignores a failed flush; a busted frame is dropped below.
			let _ = silk_enc.finish();
			nb_compr_bytes = ret;
		} else {
			nb_compr_bytes = (max_data_bytes - 1) - redundancy_bytes;
			let open = enc.as_mut().expect("the range coder is still open");
			// When SILK overran the space, libopus's shrink moves no bytes, since SILK writes
			// no raw bits, and the overrun skips CELT below.
			if open.range_bytes() + open.raw_written().len() <= nb_compr_bytes {
				open.shrink(nb_compr_bytes);
			}
		}

		if redundancy || self.state.mode != Mode::Silk {
			self.celt
				.set_analysis(analysis_info.valid.then(|| analysis_info.celt()));
		}
		if self.state.mode == Mode::Hybrid {
			self.celt.set_silk_info(SilkInfo {
				signal_type: signal_type_code(self.silk_mode.signal_type),
				offset: self.silk_mode.offset,
			});
		}

		// A 5 ms redundant frame for CELT to SILK. libopus codes it straight after the main
		// frame's budget; it lands after the main frame once that is coded.
		let mut redundant = [0u8; 257];
		if redundancy && celt_to_silk {
			self.celt.set_start_band(0);
			self.celt.set_vbr(false);
			self.celt.set_bitrate(Bitrate::Max);
			self.celt
				.encode(
					pcm_buf,
					fs as usize / 200,
					range::Encoder::new(&mut redundant[..redundancy_bytes]),
				)
				.map_err(|_| Error::Internal)?;
			redundant_range = self.celt.final_range();
			self.celt.reset();
		}

		self.celt.set_start_band(start_band);

		if self.state.mode != Mode::Silk {
			self.celt.set_vbr(true);
			if self.state.mode == Mode::Hybrid {
				let bitrate = self.bitrate_bps - self.silk_mode.bit_rate;
				// libopus's setter rejects what CELT cannot code, keeping the last rate.
				if bitrate > 500 {
					self.celt.set_bitrate(Bitrate::Bits(bitrate));
				}
				self.celt.set_vbr_constraint(false);
			} else {
				self.celt.set_vbr_constraint(true);
				self.celt.set_bitrate(Bitrate::Bits(self.bitrate_bps));
			}
			if self.state.prev_mode.is_some_and(|prev| prev != self.state.mode) {
				self.celt.reset();
				// Prefill, discarding the output, failure included.
				let mut dummy = [0u8; 2];
				let _ = self.celt.encode(tmp_prefill, quarter, range::Encoder::new(&mut dummy));
				self.celt.set_prediction(0);
			}
			let main = enc.take().expect("the range coder is still open");
			let tell = main.tell() as usize;
			// Otherwise the budget is already busted.
			if tell <= 8 * nb_compr_bytes {
				ret = self
					.celt
					.encode(pcm_buf, frame_size, main)
					.map_err(|_| Error::Internal)?
					.len();
				if redundancy && celt_to_silk && self.state.mode == Mode::Hybrid {
					nb_compr_bytes = ret;
				}
			} else {
				busted = tell > (max_data_bytes - 1) * 8;
			}
			// Even a skipped encode reports CELT's last range, as libopus does.
			main_range = self.celt.final_range();
		}
		if redundancy && celt_to_silk {
			data[1 + nb_compr_bytes..1 + nb_compr_bytes + redundancy_bytes]
				.copy_from_slice(&redundant[..redundancy_bytes]);
		}

		// A 5 ms redundant frame for SILK to CELT.
		if redundancy && !celt_to_silk {
			let n2 = fs as usize / 200;
			let n4 = fs as usize / 400;
			self.celt.reset();
			self.celt.set_start_band(0);
			self.celt.set_prediction(0);
			self.celt.set_vbr(false);
			self.celt.set_bitrate(Bitrate::Max);
			if self.state.mode == Mode::Hybrid {
				// Shrink the packet to what CELT used.
				nb_compr_bytes = ret;
			}
			// Prefill, discarding the output, failure included.
			let mut dummy = [0u8; 2];
			let _ = self.celt.encode(
				&pcm_buf[channels * (frame_size - n2 - n4)..],
				n4,
				range::Encoder::new(&mut dummy),
			);
			self.celt
				.encode(
					&pcm_buf[channels * (frame_size - n2)..],
					n2,
					range::Encoder::new(&mut data[1 + nb_compr_bytes..1 + nb_compr_bytes + redundancy_bytes]),
				)
				.map_err(|_| Error::Internal)?;
			redundant_range = self.celt.final_range();
		}
		self.state.final_range = main_range ^ redundant_range;

		data[0] = gen_toc(self.state.mode, frame_rate, curr_bandwidth, stream_channels);

		self.state.prev_mode = Some(if to_celt { Mode::Celt } else { self.state.mode });
		self.state.prev_channels = stream_channels;
		self.state.prev_framesize = frame_size;
		self.state.first = false;

		if self.use_dtx && !self.silk_mode.use_dtx {
			if decide_dtx_mode(
				activity.unwrap_or(true),
				&mut self.state.nb_no_activity_ms_q1,
				2 * 1000 * frame_size as i32 / fs,
			) {
				data[0] = gen_toc(self.state.mode, frame_rate, curr_bandwidth, stream_channels);
				self.state.final_range = 0;
				return Ok(1);
			}
		} else {
			self.state.nb_no_activity_ms_q1 = 0;
		}

		// When SILK busted its budget, have the decoder conceal the frame.
		if busted {
			if max_data_bytes < 2 {
				return Err(Error::BufferTooSmall);
			}
			data[1] = 0;
			ret = 1;
			self.state.final_range = 0;
		} else if self.state.mode == Mode::Silk && !redundancy {
			// The range decoder fills in trailing zeros, which SILK alone can drop; the MDCT
			// modes need the length for allocation.
			while ret > 2 && data[ret] == 0 {
				ret -= 1;
			}
		}
		// Count the TOC and redundancy.
		Ok(ret + 1 + redundancy_bytes)
	}
}

/// What [`Encoder::encode_native`] decided for a frame.
#[derive(Clone, Copy)]
struct FrameFlags {
	is_silence: bool,
	redundancy: bool,
	celt_to_silk: bool,
	prefill: Prefill,
	equiv_rate: i32,
	to_celt: bool,
}

/// The TOC byte for a single frame.
fn gen_toc(mode: Mode, mut framerate: i32, bandwidth: Bandwidth, channels: usize) -> u8 {
	let mut period = 0;
	while framerate < 400 {
		framerate <<= 1;
		period += 1;
	}
	let bw = rank(bandwidth) as i32;
	let toc = match mode {
		Mode::Silk => (bw << 5) | ((period - 2) << 3),
		Mode::Celt => 0x80 | ((bw - 1).max(0) << 5) | (period << 3),
		Mode::Hybrid => 0x60 | ((bw - 3) << 4) | ((period - 2) << 3),
	};
	(toc | (i32::from(channels == 2) << 2)) as u8
}

fn bits_to_bitrate(bits: i32, fs: i32, frame_size: usize) -> i32 {
	bits * (6 * fs / frame_size as i32) / 6
}

fn bitrate_to_bits(bitrate: i32, fs: i32, frame_size: usize) -> i32 {
	bitrate * 6 / (6 * fs / frame_size as i32)
}

fn inner_prod(x: &[f32], y: &[f32]) -> f32 {
	let mut xy = 0.0f32;
	for (&a, &b) in x.iter().zip(y) {
		xy += a * b;
	}
	xy
}

fn is_digital_silence(pcm: &[f32], lsb_depth: u32) -> bool {
	let mut hi = 0.0f32;
	let mut lo = 0.0f32;
	for &x in pcm {
		hi = max(hi, x);
		lo = min(lo, x);
	}
	max(hi, -lo) <= 1.0 / (1u32 << lsb_depth) as f32
}

/// The mean energy per sample.
fn compute_frame_energy(pcm: &[f32]) -> f32 {
	inner_prod(pcm, pcm) / pcm.len() as f32
}

/// How wide the stereo image is, from 0 to 1, followed over about a second.
fn compute_stereo_width(pcm: &[f32], frame_size: usize, fs: i32, mem: &mut StereoWidth) -> f32 {
	let frame_rate = fs / frame_size as i32;
	let short_alpha = 25.0 / 50.max(frame_rate) as f32;
	let (mut xx, mut xy, mut yy) = (0.0f32, 0.0f32, 0.0f32);
	// Four samples at a time; 2.5 ms at 12 kHz drops its last two.
	let mut i = 0;
	while i + 3 < frame_size {
		let (mut pxx, mut pxy, mut pyy) = (0.0f32, 0.0f32, 0.0f32);
		for j in 0..4 {
			let x = pcm[2 * (i + j)];
			let y = pcm[2 * (i + j) + 1];
			if j == 0 {
				pxx = x * x;
				pxy = x * y;
				pyy = y * y;
			} else {
				pxx += x * x;
				pxy += x * y;
				pyy += y * y;
			}
		}
		xx += pxx;
		xy += pxy;
		yy += pyy;
		i += 4;
	}
	if xx.is_nan() || xx >= 1e9 || yy.is_nan() || yy >= 1e9 {
		(xx, xy, yy) = (0.0, 0.0, 0.0);
	}
	mem.xx += short_alpha * (xx - mem.xx);
	// Not `xy += alpha * (xy - mem.xy)`, which overflows on an abrupt sign change.
	mem.xy = (1.0 - short_alpha) * mem.xy + short_alpha * xy;
	mem.yy += short_alpha * (yy - mem.yy);
	mem.xx = max(0.0, mem.xx);
	mem.xy = max(0.0, mem.xy);
	mem.yy = max(0.0, mem.yy);
	if max(mem.xx, mem.yy) > 8e-4 {
		let sqrt_xx = sqrt(mem.xx);
		let sqrt_yy = sqrt(mem.yy);
		let qrrt_xx = sqrt(sqrt_xx);
		let qrrt_yy = sqrt(sqrt_yy);
		// Inter-channel correlation.
		mem.xy = min(mem.xy, sqrt_xx * sqrt_yy);
		let corr = mem.xy / (EPSILON + sqrt_xx * sqrt_yy);
		// Approximate loudness difference.
		let ldiff = (qrrt_xx - qrrt_yy).abs() / (EPSILON + qrrt_xx + qrrt_yy);
		let width = min(1.0, sqrt(1.0 - corr * corr)) * ldiff;
		// Smoothed over a second, then peak-followed.
		mem.smoothed_width += (width - mem.smoothed_width) / frame_rate as f32;
		mem.max_follower = max(mem.max_follower - 0.02 / frame_rate as f32, mem.smoothed_width);
	}
	min(1.0, 20.0 * mem.max_follower)
}

/// The rate SILK gets of a hybrid frame's total.
fn compute_silk_rate_for_hybrid(rate: i32, bandwidth: Bandwidth, frame20ms: bool, channels: usize) -> i32 {
	// Total, then SILK's share at 10 and 20 ms without FEC.
	const RATE_TABLE: [[i32; 3]; 7] = [
		[0, 0, 0],
		[12000, 10000, 10000],
		[16000, 13500, 13500],
		[20000, 16000, 16000],
		[24000, 18000, 18000],
		[32000, 22000, 22000],
		[64000, 38000, 38000],
	];
	let channels = channels as i32;
	let rate = rate / channels;
	let entry = 1 + usize::from(frame20ms);
	let i = (1..RATE_TABLE.len())
		.find(|&i| RATE_TABLE[i][0] > rate)
		.unwrap_or(RATE_TABLE.len());
	let mut silk_rate = if i == RATE_TABLE.len() {
		// Half the extra bits to SILK.
		RATE_TABLE[i - 1][entry] + (rate - RATE_TABLE[i - 1][0]) / 2
	} else {
		let (lo, hi) = (RATE_TABLE[i - 1][entry], RATE_TABLE[i][entry]);
		let (x0, x1) = (RATE_TABLE[i - 1][0], RATE_TABLE[i][0]);
		(lo * (x1 - rate) + hi * (rate - x0)) / (x1 - x0)
	};
	if bandwidth == Bandwidth::SuperWide {
		silk_rate += 300;
	}
	silk_rate *= channels;
	// Calibrated at 32 kb/s stereo.
	if channels == 2 && rate >= 12000 {
		silk_rate -= 1000;
	}
	silk_rate
}

/// The rate of 20 ms frames at complexity 10 VBR equivalent to `bitrate`. Without packet
/// loss, the mode makes no difference.
fn compute_equiv_rate(bitrate: i32, channels: usize, frame_rate: i32) -> i32 {
	let mut equiv = bitrate;
	// Smaller frames' overhead.
	if frame_rate > 50 {
		equiv -= (40 * channels as i32 + 20) * (frame_rate - 50);
	}
	// Complexity makes about 10% difference from 0 to 10.
	equiv * (90 + COMPLEXITY) / 100
}

/// Whether to send a DTX frame, counting how long the input has been inactive.
fn decide_dtx_mode(activity: bool, nb_no_activity_ms_q1: &mut i32, frame_size_ms_q1: i32) -> bool {
	if activity {
		*nb_no_activity_ms_q1 = 0;
		return false;
	}
	*nb_no_activity_ms_q1 += frame_size_ms_q1;
	if *nb_no_activity_ms_q1 > NB_SPEECH_FRAMES_BEFORE_DTX * 20 * 2 {
		if *nb_no_activity_ms_q1 <= (NB_SPEECH_FRAMES_BEFORE_DTX + MAX_CONSECUTIVE_DTX) * 20 * 2 {
			return true;
		}
		*nb_no_activity_ms_q1 = NB_SPEECH_FRAMES_BEFORE_DTX * 20 * 2;
	}
	false
}

/// Bytes for a redundant frame at a mode switch, or 0 when too few to be worth it.
fn compute_redundancy_bytes(max_data_bytes: i32, bitrate_bps: i32, frame_rate: i32, channels: usize) -> i32 {
	let channels = channels as i32;
	let base_bits = 40 * channels + 20;
	// The equivalent rate for 5 ms frames, raised further since the frame is short.
	let redundancy_rate = bitrate_bps + base_bits * (200 - frame_rate);
	let redundancy_rate = 3 * redundancy_rate / 2;
	let redundancy_bytes = redundancy_rate / 1600;
	// The most the cap allows.
	let available_bits = max_data_bytes * 8 - 2 * base_bits;
	let cap = (available_bits * 240 / (240 + 48000 / frame_rate) + base_bits) / 8;
	let redundancy_bytes = redundancy_bytes.min(cap);
	if redundancy_bytes > 4 + 8 * channels {
		redundancy_bytes.min(257)
	} else {
		0
	}
}

/// The signal type as CELT's `SILKInfo` numbers it.
fn signal_type_code(signal_type: SignalType) -> i32 {
	match signal_type {
		SignalType::Inactive => 0,
		SignalType::Unvoiced => 1,
		SignalType::Voiced => 2,
	}
}

/// SILK's variable high-pass filter at `cutoff_hz`, for VoIP.
fn hp_cutoff(input: &[f32], cutoff_hz: i32, out: &mut [f32], hp_mem: &mut [f32; 4], channels: usize, fs: i32) {
	// SILK_FIX_CONST(1.5 * 3.14159 / 1000, 19) and SILK_FIX_CONST(0.92, 9).
	const PI_Q19: i32 = 2471;
	const R_Q9: i32 = 471;
	let fc_q19 = smulbb(PI_Q19, cutoff_hz) / (fs / 1000);
	let r_q28 = (1 << 28) - R_Q9 * fc_q19;
	// b = r * [1; -2; 1], a = [1; -2 * r * (1 - 0.5 * Fc^2); r^2].
	let b_q28 = [r_q28, -r_q28 << 1, r_q28];
	let r_q22 = r_q28 >> 6;
	let a_q28 = [smulww(r_q22, smulww(fc_q19, fc_q19) - (2 << 22)), smulww(r_q22, r_q22)];
	let (mem0, mem1) = hp_mem.split_at_mut(2);
	biquad(input, b_q28, a_q28, mem0, out, channels, 0);
	if channels == 2 {
		biquad(input, b_q28, a_q28, mem1, out, channels, 1);
	}
}

/// `silk_biquad_res`: a direct form II transposed biquad over channel `c` of `channels`.
fn biquad(input: &[f32], b_q28: [i32; 3], a_q28: [i32; 2], s: &mut [f32], out: &mut [f32], channels: usize, c: usize) {
	let scale = 1.0 / (1u32 << 28) as f32;
	let a = a_q28.map(|a| a as f32 * scale);
	let b = b_q28.map(|b| b as f32 * scale);
	for (x, y) in input
		.iter()
		.skip(c)
		.step_by(channels)
		.zip(out.iter_mut().skip(c).step_by(channels))
	{
		let inval = *x;
		let vout = s[0] + b[0] * inval;
		s[0] = s[1] - vout * a[0] + b[1] * inval;
		s[1] = -vout * a[1] + b[2] * inval + VERY_SMALL;
		*y = vout;
	}
}

/// A first-order DC blocker at `cutoff_hz`, for audio.
fn dc_reject(input: &[f32], cutoff_hz: i32, out: &mut [f32], hp_mem: &mut [f32; 4], channels: usize, fs: i32) {
	let coef = 6.3 * cutoff_hz as f32 / fs as f32;
	let coef2 = 1.0 - coef;
	if channels == 2 {
		let (mut m0, mut m2) = (hp_mem[0], hp_mem[2]);
		for (x, y) in input.as_chunks::<2>().0.iter().zip(out.as_chunks_mut::<2>().0) {
			let (x0, x1) = (x[0], x[1]);
			y[0] = x0 - m0;
			y[1] = x1 - m2;
			m0 = coef * x0 + VERY_SMALL + coef2 * m0;
			m2 = coef * x1 + VERY_SMALL + coef2 * m2;
		}
		hp_mem[0] = m0;
		hp_mem[2] = m2;
	} else {
		let mut m0 = hp_mem[0];
		for (&x, y) in input.iter().zip(out.iter_mut()) {
			*y = x - m0;
			m0 = coef * x + VERY_SMALL + coef2 * m0;
		}
		hp_mem[0] = m0;
	}
}

/// The CELT window's squared value at `i` of an overlap at `fs`, for crossfades.
fn fade_weight(i: usize, inc: usize) -> f32 {
	let w = WINDOW[i * inc];
	w * w
}

/// Narrow stereo from width `g1` to `g2` over the overlap, then hold `g2`, in place.
fn stereo_fade(buf: &mut [f32], g1: f32, g2: f32, frame_size: usize, channels: usize, fs: i32) {
	let inc = 1.max(48000 / fs as usize);
	let overlap = OVERLAP / inc;
	let g1 = 1.0 - g1;
	let g2 = 1.0 - g2;
	for i in 0..frame_size {
		let g = if i < overlap {
			let w = fade_weight(i, inc);
			w * g2 + (1.0 - w) * g1
		} else {
			g2
		};
		let diff = 0.5 * (buf[i * channels] - buf[i * channels + 1]);
		let diff = g * diff;
		buf[i * channels] -= diff;
		buf[i * channels + 1] += diff;
	}
}

/// Fade the gain from `g1` to `g2` over the overlap, then hold `g2`, in place.
fn gain_fade(buf: &mut [f32], g1: f32, g2: f32, frame_size: usize, channels: usize, fs: i32) {
	let inc = 1.max(48000 / fs as usize);
	let overlap = OVERLAP / inc;
	for i in 0..overlap.min(frame_size) {
		let w = fade_weight(i, inc);
		let g = w * g2 + (1.0 - w) * g1;
		for c in 0..channels {
			buf[i * channels + c] *= g;
		}
	}
	for c in 0..channels {
		for i in overlap..frame_size {
			buf[i * channels + c] *= g2;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn bitrate_defaults_from_the_rate_and_clamps() {
		let mut encoder = Encoder::new(48_000, 2, Application::Voip).unwrap();
		// 60 per 2.5 ms frame, plus the rate per channel, until a frame is encoded.
		assert_eq!(encoder.bitrate().unwrap(), 60 * 400 + 96_000);
		encoder.set_bitrate(32_000).unwrap();
		assert_eq!(encoder.bitrate().unwrap(), 32_000);
		encoder.set_bitrate(1).unwrap();
		assert_eq!(encoder.bitrate().unwrap(), 500);
		assert_eq!(encoder.set_bitrate(0), Err(Error::BadArg));
		assert_eq!(encoder.lookahead().unwrap(), 120 + 192);
	}

	#[test]
	fn rejects_bad_arguments() {
		assert_eq!(Encoder::new(44_100, 2, Application::Audio).err(), Some(Error::BadArg));
		assert_eq!(Encoder::new(48_000, 3, Application::Audio).err(), Some(Error::BadArg));

		let mut encoder = Encoder::new(48_000, 2, Application::Audio).unwrap();
		let mut packet = [0u8; 4000];
		// Not a whole number of stereo frames.
		assert_eq!(encoder.encode_float(&[0.0; 3], &mut packet), Err(Error::BadArg));
		// Not an Opus frame duration.
		assert_eq!(encoder.encode_float(&[0.0; 100 * 2], &mut packet), Err(Error::BadArg));
		assert_eq!(encoder.encode_float(&[0.0; 5760 * 4], &mut packet), Err(Error::BadArg));
		// 120 ms is the longest frame Opus codes.
		assert!(encoder.encode_float(&[0.0; 5760 * 2], &mut packet).is_ok());
		assert_eq!(encoder.encode_float(&[0.0; 960 * 2], &mut []), Err(Error::BadArg));

		// A rejected bitrate keeps the last one.
		encoder.set_bitrate(64_000).unwrap();
		assert_eq!(encoder.set_bitrate(i32::MAX as u32 + 1), Err(Error::BadArg));
		assert_eq!(encoder.bitrate(), Ok(64_000));
	}
}
