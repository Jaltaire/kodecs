//! The SILK encoder, ported from libopus 1.6.1's non-ML float encode path: silk/enc_API.c,
//! init_encoder.c, and silk/float's encoder state.
//! Copyright (c) 2006-2011 Skype Limited.

mod analysis;
mod control;
mod dsp;
mod filters;
mod frame;
mod gain;
mod indices;
#[cfg(feature = "internals")]
pub(crate) mod internals;
mod ltp;
mod nlsf;
mod nsq;
mod pitch;
mod pulses;
mod stereo;
mod vad;

pub(in crate::safe) use super::channel::SignalType;
use super::channel::{Coding, Indices};
use super::fixed::{limit, lin2log, rshift_round, smlawb, smulbb};
use super::resampler::Resampler;
use super::tables::{LBRR_FLAGS_2_ICDF, LBRR_FLAGS_3_ICDF, QUANTIZATION_OFFSETS_Q10};
use super::{Error, range};
use super::{LTP_ORDER, MAX_API_FRAME_LENGTH, MAX_FRAME_LENGTH, MAX_FRAMES_PER_PACKET, MAX_LPC_ORDER, MAX_NB_SUBFR};
use crate::safe::math::{CELT_SIG_SCALE, float2int};

/// The highest noise shaping filter order.
const MAX_SHAPE_LPC_ORDER: usize = 24;
/// The most delayed-decision states the noise shaping quantizer keeps.
const MAX_DEL_DEC_STATES: usize = 4;
/// Look-ahead for noise shape analysis.
const LA_SHAPE_MS: usize = 5;
const LA_SHAPE_MAX: usize = LA_SHAPE_MS * 16;
/// Look-ahead for pitch analysis.
const LA_PITCH_MS: usize = 2;
const LA_PITCH_MAX: usize = LA_PITCH_MS * 16;
/// The highest whitening filter order in pitch analysis.
const MAX_FIND_PITCH_LPC_ORDER: usize = 16;
const FIND_PITCH_LPC_WIN_MS: usize = 20 + (LA_PITCH_MS << 1);
const FIND_PITCH_LPC_WIN_MS_2_SF: usize = 10 + (LA_PITCH_MS << 1);
const FIND_PITCH_LPC_WIN_MAX: usize = FIND_PITCH_LPC_WIN_MS * 16;
/// The longest noise shaping analysis window: 15 ms at 16 kHz.
const SHAPE_LPC_WIN_MAX: usize = 15 * 16;
/// The voice activity detector's bands.
const VAD_N_BANDS: usize = 4;
use super::channel::N_LEVELS_QGAIN;
/// 20 ms of input history, the frame, and the shaping look-ahead.
const X_BUF_LENGTH: usize = 2 * MAX_FRAME_LENGTH + LA_SHAPE_MAX;
/// `SILK_FIX_CONST( SPEECH_ACTIVITY_DTX_THRES, 8 )`: the activity below which a frame is
/// inactive, 0.05.
const SPEECH_ACTIVITY_DTX_THRES_Q8: i32 = 13;
/// `NB_SPEECH_FRAMES_BEFORE_DTX`: 200 ms of inactive frames.
const NB_SPEECH_FRAMES_BEFORE_DTX: i32 = 10;
/// `SILK_FIX_CONST( ( 1 - SPEECH_ACTIVITY_DTX_THRES ) / MAX_BANDWIDTH_SWITCH_DELAY_MS, 16 + 8 )`.
const SWITCH_THRES_SLOPE_Q24: i32 = 3188;
/// `BITRESERVOIR_DECAY_TIME_MS`.
const BITRESERVOIR_DECAY_TIME_MS: i32 = 500;

/// Parameters [`control`] derives from the rate, packet size, and complexity.
#[derive(Clone, Copy, Debug, Default)]
struct Config {
	/// The internal rate in kHz: 8, 12, or 16, or 0 before the first configuration.
	pub fs_khz: usize,
	/// 5 ms subframes per frame: 2 or 4.
	pub nb_subfr: usize,
	pub frame_length: usize,
	pub subfr_length: usize,
	pub ltp_mem_length: usize,
	pub la_pitch: usize,
	pub la_shape: usize,
	pub shape_win_length: usize,
	pub pitch_lpc_win_length: usize,
	pub max_pitch_lag: usize,
	pub predict_lpc_order: usize,
	pub shaping_lpc_order: usize,
	/// 0 to 2, `SILK_PE_MIN_COMPLEX` to `SILK_PE_MAX_COMPLEX`.
	pub pitch_estimation_complexity: usize,
	pub pitch_estimation_lpc_order: usize,
	pub pitch_estimation_threshold_q16: i32,
	pub n_states_delayed_decision: usize,
	pub use_interpolated_nlsfs: bool,
	pub nlsf_msvq_survivors: usize,
	pub warping_q16: i32,
	/// 0 to 10.
	pub complexity: i32,
	/// 10, 20, 40, or 60.
	pub packet_size_ms: i32,
	/// 1 to 3.
	pub n_frames_per_packet: usize,
}

impl Config {
	/// The NLSF codebook for the internal rate.
	pub fn codebook(&self) -> &'static super::nlsf::Codebook {
		if self.fs_khz == 16 {
			&super::nlsf::WB
		} else {
			&super::nlsf::NB_MB
		}
	}

	/// `pitch_lag_low_bits_iCDF`.
	pub fn pitch_lag_low_bits_icdf(&self) -> &'static [u8] {
		use super::tables::{UNIFORM4_ICDF, UNIFORM6_ICDF, UNIFORM8_ICDF};
		match self.fs_khz {
			16 => &UNIFORM8_ICDF,
			12 => &UNIFORM6_ICDF,
			_ => &UNIFORM4_ICDF,
		}
	}

	/// `pitch_contour_iCDF`.
	pub fn pitch_contour_icdf(&self) -> &'static [u8] {
		use super::tables::{
			PITCH_CONTOUR_10_MS_ICDF, PITCH_CONTOUR_10_MS_NB_ICDF, PITCH_CONTOUR_ICDF, PITCH_CONTOUR_NB_ICDF,
		};
		match (self.fs_khz == 8, self.nb_subfr == MAX_NB_SUBFR) {
			(true, true) => &PITCH_CONTOUR_NB_ICDF,
			(true, false) => &PITCH_CONTOUR_10_MS_NB_ICDF,
			(false, true) => &PITCH_CONTOUR_ICDF,
			(false, false) => &PITCH_CONTOUR_10_MS_ICDF,
		}
	}
}

/// The previous frame's signal type and lag index, for conditional entropy coding.
#[derive(Clone, Copy, Debug, Default)]
struct EcPrev {
	pub signal_type: SignalType,
	pub lag_index: i16,
}

/// `silk_encoder_control_FLP`: one frame's analysis results.
#[derive(Clone, Copy, Debug)]
struct FrameControl {
	pub gains: [f32; MAX_NB_SUBFR],
	/// Interpolated coefficients for the first half, then the frame's own.
	pub pred_coef: [[f32; MAX_LPC_ORDER]; 2],
	pub ltp_coef: [f32; LTP_ORDER * MAX_NB_SUBFR],
	pub ltp_scale: f32,
	pub pitch_l: [i32; MAX_NB_SUBFR],
	pub ar: [f32; MAX_NB_SUBFR * MAX_SHAPE_LPC_ORDER],
	pub lf_ma_shp: [f32; MAX_NB_SUBFR],
	pub lf_ar_shp: [f32; MAX_NB_SUBFR],
	pub tilt: [f32; MAX_NB_SUBFR],
	pub harm_shape_gain: [f32; MAX_NB_SUBFR],
	pub lambda: f32,
	pub input_quality: f32,
	pub coding_quality: f32,
	pub pred_gain: f32,
	pub ltp_pred_cod_gain: f32,
	pub res_nrg: [f32; MAX_NB_SUBFR],
	pub gains_unq_q16: [i32; MAX_NB_SUBFR],
	pub last_gain_index_prev: i8,
}

impl FrameControl {
	/// An all-zero control, as C leaves it before analysis fills it.
	pub fn new() -> Self {
		Self {
			gains: [0.0; MAX_NB_SUBFR],
			pred_coef: [[0.0; MAX_LPC_ORDER]; 2],
			ltp_coef: [0.0; LTP_ORDER * MAX_NB_SUBFR],
			ltp_scale: 0.0,
			pitch_l: [0; MAX_NB_SUBFR],
			ar: [0.0; MAX_NB_SUBFR * MAX_SHAPE_LPC_ORDER],
			lf_ma_shp: [0.0; MAX_NB_SUBFR],
			lf_ar_shp: [0.0; MAX_NB_SUBFR],
			tilt: [0.0; MAX_NB_SUBFR],
			harm_shape_gain: [0.0; MAX_NB_SUBFR],
			lambda: 0.0,
			input_quality: 0.0,
			coding_quality: 0.0,
			pred_gain: 0.0,
			ltp_pred_cod_gain: 0.0,
			res_nrg: [0.0; MAX_NB_SUBFR],
			gains_unq_q16: [0; MAX_NB_SUBFR],
			last_gain_index_prev: 0,
		}
	}
}

/// `silk_shape_state_FLP`.
#[derive(Clone, Copy, Debug, Default)]
struct ShapeState {
	pub last_gain_index: i8,
	pub harm_shape_gain_smth: f32,
	pub tilt_smth: f32,
}

/// One channel's encoder state: `silk_encoder_state_FLP`.
#[derive(Clone, Debug)]
struct Channel {
	pub config: Config,
	/// The smoothed log pitch frequency the Opus layer's high-pass filter follows.
	pub variable_hp_smth1_q15: i32,
	pub lp: filters::LpState,
	pub vad: vad::State,
	pub nsq: nsq::State,
	pub prev_nlsfq_q15: [i16; MAX_LPC_ORDER],
	pub speech_activity_q8: i32,
	pub allow_bandwidth_switch: bool,
	pub lbrr_prev_last_gain_index: i8,
	pub prev_signal_type: SignalType,
	pub prev_lag: i32,
	pub api_fs_hz: i32,
	pub prev_api_fs_hz: i32,
	pub max_internal_fs_hz: i32,
	pub min_internal_fs_hz: i32,
	pub desired_internal_fs_hz: i32,
	pub target_rate_bps: i32,
	pub packet_loss_perc: i32,
	pub frame_counter: i32,
	pub sum_log_gain_q7: i32,
	pub first_frame_after_reset: bool,
	pub controlled_since_last_payload: bool,
	pub use_cbr: bool,
	pub prefill: bool,
	pub input_quality_bands_q15: [i32; VAD_N_BANDS],
	pub input_tilt_q15: i32,
	pub snr_db_q7: i32,
	pub vad_flags: [bool; MAX_FRAMES_PER_PACKET],
	pub lbrr_flag: bool,
	pub lbrr_flags: [bool; MAX_FRAMES_PER_PACKET],
	pub indices: Indices,
	pub pulses: [i8; MAX_FRAME_LENGTH],
	/// The resampled input, after two samples of history.
	pub input_buf: [i16; MAX_FRAME_LENGTH + 2],
	pub input_buf_ix: usize,
	pub n_frames_encoded: usize,
	pub ec_prev: EcPrev,
	/// From the API rate to the internal rate, once configured.
	pub resampler: Option<Resampler>,
	pub use_dtx: bool,
	pub in_dtx: bool,
	pub no_speech_counter: i32,
	pub lbrr_enabled: bool,
	pub lbrr_gain_increases: i32,
	pub indices_lbrr: [Indices; MAX_FRAMES_PER_PACKET],
	pub pulses_lbrr: [[i8; MAX_FRAME_LENGTH]; MAX_FRAMES_PER_PACKET],
	pub shape: ShapeState,
	/// Input history, the frame, and look-ahead, for pitch and noise shape analysis.
	pub x_buf: [f32; X_BUF_LENGTH],
	/// The pitch estimator's normalized correlation.
	pub ltp_corr: f32,
}

impl Channel {
	/// The all-zero state C's memset leaves.
	fn zeroed() -> Self {
		Self {
			config: Config::default(),
			variable_hp_smth1_q15: 0,
			lp: filters::LpState::default(),
			vad: vad::State::default(),
			nsq: nsq::State::new(),
			prev_nlsfq_q15: [0; MAX_LPC_ORDER],
			speech_activity_q8: 0,
			allow_bandwidth_switch: false,
			lbrr_prev_last_gain_index: 0,
			prev_signal_type: SignalType::Inactive,
			prev_lag: 0,
			api_fs_hz: 0,
			prev_api_fs_hz: 0,
			max_internal_fs_hz: 0,
			min_internal_fs_hz: 0,
			desired_internal_fs_hz: 0,
			target_rate_bps: 0,
			packet_loss_perc: 0,
			frame_counter: 0,
			sum_log_gain_q7: 0,
			first_frame_after_reset: false,
			controlled_since_last_payload: false,
			use_cbr: false,
			prefill: false,
			input_quality_bands_q15: [0; VAD_N_BANDS],
			input_tilt_q15: 0,
			snr_db_q7: 0,
			vad_flags: [false; MAX_FRAMES_PER_PACKET],
			lbrr_flag: false,
			lbrr_flags: [false; MAX_FRAMES_PER_PACKET],
			indices: Indices::default(),
			pulses: [0; MAX_FRAME_LENGTH],
			input_buf: [0; MAX_FRAME_LENGTH + 2],
			input_buf_ix: 0,
			n_frames_encoded: 0,
			ec_prev: EcPrev::default(),
			resampler: None,
			use_dtx: false,
			in_dtx: false,
			no_speech_counter: 0,
			lbrr_enabled: false,
			lbrr_gain_increases: 0,
			indices_lbrr: [Indices::default(); MAX_FRAMES_PER_PACKET],
			pulses_lbrr: [[0; MAX_FRAME_LENGTH]; MAX_FRAMES_PER_PACKET],
			shape: ShapeState::default(),
			x_buf: [0.0; X_BUF_LENGTH],
			ltp_corr: 0.0,
		}
	}

	/// `silk_init_encoder`: a channel that has encoded nothing yet.
	pub fn new() -> Self {
		Self {
			variable_hp_smth1_q15: (lin2log(control::VARIABLE_HP_MIN_CUTOFF_Q16) - (16 << 7)) << 8,
			// Deactivates NLSF interpolation and pitch prediction.
			first_frame_after_reset: true,
			vad: vad::State::new(),
			..Self::zeroed()
		}
	}
}

/// `silk_EncControlStruct`, without DRED: how the Opus layer drives the encoder.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Control {
	/// Input channels, 1 or 2.
	pub api_channels: usize,
	/// Coded channels, 1 or 2.
	pub internal_channels: usize,
	/// The input rate in Hz.
	pub api_sample_rate: i32,
	pub max_internal_sample_rate: i32,
	pub min_internal_sample_rate: i32,
	pub desired_internal_sample_rate: i32,
	/// 10, 20, 40, or 60.
	pub payload_size_ms: i32,
	pub bit_rate: i32,
	pub packet_loss_percentage: i32,
	/// 0 to 10.
	pub complexity: i32,
	/// Whether this packet codes in-band FEC.
	pub lbrr_coded: bool,
	pub use_dtx: bool,
	pub use_cbr: bool,
	/// The most bits a packet may use.
	pub max_bits: i32,
	/// Smoothly downmix to mono, before a stereo to mono switch.
	pub to_mono: bool,
	/// Whether the Opus encoder lets SILK switch bandwidth.
	pub opus_can_switch: bool,
	/// Code frames as independently as possible.
	pub reduced_dependency: bool,
	/// Output: the internal rate in Hz.
	pub internal_sample_rate: i32,
	/// Output: bandwidth switching is allowed, at low voice activity.
	pub allow_bandwidth_switch: bool,
	/// Output: wideband without the variable low-pass filter.
	pub in_wb_mode_without_variable_lp: bool,
	/// Output.
	pub stereo_width_q14: i32,
	/// Output: ready to switch bandwidth.
	pub switch_ready: bool,
	/// Output: the last frame's signal type.
	pub signal_type: SignalType,
	/// Output: the last frame's quantization offset.
	pub offset: i32,
}

/// How [`Encoder::encode`] treats its input, as `prefillFlag`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prefill {
	/// Encode normally.
	None,
	/// Reset, then only fill the buffers with 10 ms of input.
	Reset,
	/// As [`Prefill::Reset`], keeping the variable low-pass filter's state.
	KeepLowPass,
}

/// A SILK encoder for up to two channels: `silk_encoder`.
#[derive(Clone, Debug)]
pub(crate) struct Encoder {
	stereo: stereo::State,
	n_bits_used_lbrr: i32,
	n_bits_exceeded: i32,
	n_channels_api: usize,
	n_channels_internal: usize,
	n_prev_channels_internal: usize,
	time_since_switch_allowed_ms: i32,
	allow_bandwidth_switch: bool,
	prev_decode_only_middle: bool,
	channels: [Channel; 2],
}

impl Encoder {
	/// `silk_InitEncoder`: an encoder for `channels` input channels, 1 or 2.
	pub fn new(channels: usize) -> Self {
		assert!((1..=2).contains(&channels), "SILK codes one or two channels");
		Self {
			stereo: stereo::State::default(),
			n_bits_used_lbrr: 0,
			n_bits_exceeded: 0,
			n_channels_api: 1,
			n_channels_internal: 1,
			n_prev_channels_internal: 0,
			time_since_switch_allowed_ms: 0,
			allow_bandwidth_switch: false,
			prev_decode_only_middle: false,
			channels: [Channel::new(), Channel::new()],
		}
	}

	/// The first channel's `variable_HP_smth1_Q15`, which the Opus layer's high-pass filter
	/// follows.
	pub fn variable_hp_smth1_q15(&self) -> i32 {
		self.channels[0].variable_hp_smth1_q15
	}

	/// Whether SILK's DTX has stopped sending frames, as `OPUS_GET_IN_DTX` reads it.
	pub fn in_dtx(&self) -> bool {
		let silent = |ch: &Channel| ch.no_speech_counter >= NB_SPEECH_FRAMES_BEFORE_DTX;
		// The side channel counts unless only the mid channel was coded.
		silent(&self.channels[0])
			&& (self.n_channels_internal != 2 || self.prev_decode_only_middle || silent(&self.channels[1]))
	}

	/// `silk_Encode`: encode `input`, interleaved by `control.api_channels`, into `range`,
	/// returning the payload's size in bytes, or 0 while the packet is incomplete.
	///
	/// Prefilling takes 10 ms of input and no range coder, and only fills the buffers.
	/// `activity` is false when the Opus layer's voice activity detector found none.
	pub fn encode(
		&mut self,
		control: &mut Control,
		input: &[f32],
		mut range: Option<&mut range::Encoder<'_>>,
		prefill: Prefill,
		activity: bool,
	) -> Result<usize, Error> {
		let api = control.api_channels;
		if control.reduced_dependency {
			for ch in self.channels.iter_mut().take(api) {
				ch.first_frame_after_reset = true;
			}
		}
		for ch in self.channels.iter_mut().take(api) {
			ch.n_frames_encoded = 0;
		}
		control::check_control_input(control)?;
		if api < self.n_channels_internal
			|| !input.len().is_multiple_of(api)
			|| (prefill == Prefill::None) != range.is_some()
		{
			return Err(Error::BadArg);
		}
		let internal = control.internal_channels;

		control.switch_ready = false;

		if internal > self.n_channels_internal {
			// Mono to stereo: start the side channel and the stereo state afresh.
			self.channels[1] = Channel::new();
			self.stereo.pred_prev_q13 = [0; 2];
			self.stereo.s_side = [0; 2];
			self.stereo.mid_side_amp_q0 = [0, 1, 0, 1];
			self.stereo.width_prev_q14 = 0;
			self.stereo.smth_width_q14 = 1 << 14;
			if self.n_channels_api == 2 {
				self.channels[1].resampler = self.channels[0].resampler.clone();
			}
		}

		let transition =
			control.payload_size_ms != self.channels[0].config.packet_size_ms || self.n_channels_internal != internal;

		self.n_channels_api = api;
		self.n_channels_internal = internal;

		let mut n_samples_in = input.len() / api;
		let n_blocks_of_10ms = (100 * n_samples_in / control.api_sample_rate as usize) as i32;
		let tot_blocks = if n_blocks_of_10ms > 1 { n_blocks_of_10ms >> 1 } else { 1 };
		let mut curr_block = 0;
		let mut saved_control = None;
		if prefill != Prefill::None {
			if n_blocks_of_10ms != 1 {
				return Err(Error::BadArg);
			}
			// Keep the variable low-pass filter going, and the rate it was switching from.
			let lp = (prefill == Prefill::KeepLowPass).then(|| filters::LpState {
				saved_fs_khz: self.channels[0].config.fs_khz as i32,
				..self.channels[0].lp
			});
			for ch in &mut self.channels[..internal] {
				*ch = Channel::new();
				if let Some(lp) = lp {
					ch.lp = lp;
				}
			}
			saved_control = Some((control.payload_size_ms, control.complexity));
			control.payload_size_ms = 10;
			control.complexity = 0;
			for ch in &mut self.channels[..internal] {
				ch.controlled_since_last_payload = false;
				ch.prefill = true;
			}
		} else if n_blocks_of_10ms * control.api_sample_rate != 100 * n_samples_in as i32
			|| 1000 * n_samples_in as i32 > control.payload_size_ms * control.api_sample_rate
		{
			// Whole 10 ms blocks, and no more than one packet.
			return Err(Error::BadArg);
		}

		for n in 0..internal {
			// The side channel codes at the mid channel's rate.
			let force_fs_khz = if n == 1 { self.channels[0].config.fs_khz } else { 0 };
			control::control_encoder(
				&mut self.channels[n],
				control,
				self.allow_bandwidth_switch,
				force_fs_khz,
			)?;
			let n_frames_per_packet = self.channels[0].config.n_frames_per_packet;
			let ch = &mut self.channels[n];
			if ch.first_frame_after_reset || transition {
				ch.lbrr_flags[..n_frames_per_packet].fill(false);
			}
			ch.in_dtx = ch.use_dtx;
		}
		debug_assert!(internal == 1 || self.channels[0].config.fs_khz == self.channels[1].config.fs_khz);

		// Buffer and resample the input, encoding each frame once it is whole.
		let n_samples_to_buffer_max = 10 * n_blocks_of_10ms as usize * self.channels[0].config.fs_khz;
		let mut buf = [0i16; MAX_API_FRAME_LENGTH];
		let mut input = input;
		let mut n_bytes_out = 0;
		loop {
			let mut curr_n_bits_used_lbrr = 0;
			let [ch0, ch1] = &mut self.channels;
			let n_samples_to_buffer = (ch0.config.frame_length - ch0.input_buf_ix).min(n_samples_to_buffer_max);
			let n_samples_from_input = n_samples_to_buffer * ch0.api_fs_hz as usize / (ch0.config.fs_khz * 1000);
			let buf = &mut buf[..n_samples_from_input];
			if api == 2 && internal == 2 {
				let id = ch0.n_frames_encoded;
				for (b, x) in buf.iter_mut().zip(input.as_chunks::<2>().0) {
					*b = res2int16(x[0]);
				}
				// Start both resamplers from the same state when switching from mono to stereo.
				if self.n_prev_channels_internal == 1 && id == 0 {
					ch1.resampler = ch0.resampler.clone();
				}
				resample(ch0, buf)?;
				ch0.input_buf_ix += n_samples_to_buffer;

				let n_samples_to_buffer = (ch1.config.frame_length - ch1.input_buf_ix)
					.min(10 * n_blocks_of_10ms as usize * ch1.config.fs_khz);
				for (b, x) in buf.iter_mut().zip(input.as_chunks::<2>().0) {
					*b = res2int16(x[1]);
				}
				resample(ch1, buf)?;
				ch1.input_buf_ix += n_samples_to_buffer;
			} else if api == 2 && internal == 1 {
				// Downmix before resampling.
				for (b, x) in buf.iter_mut().zip(input.as_chunks::<2>().0) {
					*b = rshift_round(res2int16(x[0] + x[1]).into(), 1) as i16;
				}
				resample(ch0, buf)?;
				// On the first mono frame, average the output of both resamplers.
				if self.n_prev_channels_internal == 2 && ch0.n_frames_encoded == 0 {
					resample(ch1, buf)?;
					let (start0, start1) = (ch0.input_buf_ix + 2, ch1.input_buf_ix + 2);
					for n in 0..ch0.config.frame_length {
						let sum = i32::from(ch0.input_buf[start0 + n]) + i32::from(ch1.input_buf[start1 + n]);
						ch0.input_buf[start0 + n] = (sum >> 1) as i16;
					}
				}
				ch0.input_buf_ix += n_samples_to_buffer;
			} else {
				for (b, &x) in buf.iter_mut().zip(input) {
					*b = res2int16(x);
				}
				resample(ch0, buf)?;
				ch0.input_buf_ix += n_samples_to_buffer;
			}

			input = &input[n_samples_from_input * api..];
			n_samples_in -= n_samples_from_input;

			self.allow_bandwidth_switch = false;

			if ch0.input_buf_ix < ch0.config.frame_length {
				break;
			}
			debug_assert_eq!(ch0.input_buf_ix, ch0.config.frame_length);
			debug_assert!(internal == 1 || ch1.input_buf_ix == ch1.config.frame_length);

			let channels = &mut self.channels;
			let n_frames_per_packet = channels[0].config.n_frames_per_packet;
			if let (0, Some(range)) = (channels[0].n_frames_encoded, range.as_deref_mut()) {
				// Reserve the start of the payload for the VAD and LBRR flags.
				let icdf = [(256 - (256 >> ((n_frames_per_packet + 1) * internal))) as u8, 0];
				range.icdf(0, &icdf, 8);
				curr_n_bits_used_lbrr = range.tell() as i32;

				// The previous packet's LBRR flags.
				for ch in &mut channels[..internal] {
					let frames = ch.config.n_frames_per_packet;
					let symbol = (0..frames).fold(0, |symbol, i| symbol | usize::from(ch.lbrr_flags[i]) << i);
					ch.lbrr_flag = symbol > 0;
					if symbol > 0 && frames > 1 {
						let icdf: &[u8] = if frames == 2 {
							&LBRR_FLAGS_2_ICDF
						} else {
							&LBRR_FLAGS_3_ICDF
						};
						range.icdf(symbol - 1, icdf, 8);
					}
				}

				// The previous packet's LBRR indices and excitation.
				for i in 0..n_frames_per_packet {
					for n in 0..internal {
						if !channels[n].lbrr_flags[i] {
							continue;
						}
						if internal == 2 && n == 0 {
							stereo::encode_pred(range, &self.stereo.pred_ix[i]);
							// A side channel LBRR frame implies the side channel is coded.
							if !channels[1].lbrr_flags[i] {
								stereo::encode_mid_only(range, self.stereo.mid_only_flags[i]);
							}
						}
						let ch = &mut channels[n];
						let coding = if i > 0 && ch.lbrr_flags[i - 1] {
							Coding::Conditional
						} else {
							Coding::Independent
						};
						indices::encode(range, &ch.indices_lbrr[i], &ch.config, &mut ch.ec_prev, coding);
						let (signal_type, quant_offset_type) =
							(ch.indices_lbrr[i].signal_type, ch.indices_lbrr[i].quant_offset_type);
						pulses::encode(
							range,
							signal_type,
							quant_offset_type,
							&mut ch.pulses_lbrr[i],
							ch.config.frame_length,
						);
					}
				}

				for ch in &mut channels[..internal] {
					ch.lbrr_flags = [false; MAX_FRAMES_PER_PACKET];
				}
				curr_n_bits_used_lbrr = range.tell() as i32 - curr_n_bits_used_lbrr;
			}

			control::hp_variable_cutoff(&mut channels[0]);

			// The packet's target bits.
			let mut n_bits = control.bit_rate * control.payload_size_ms / 1000;
			if prefill == Prefill::None {
				// A moving average of the LBRR bits, reset as soon as a packet has none.
				self.n_bits_used_lbrr = if curr_n_bits_used_lbrr < 10 {
					0
				} else if self.n_bits_used_lbrr < 10 {
					curr_n_bits_used_lbrr
				} else {
					(self.n_bits_used_lbrr + curr_n_bits_used_lbrr) / 2
				};
				n_bits -= self.n_bits_used_lbrr;
			}
			// Per frame, in bits per second.
			n_bits /= n_frames_per_packet as i32;
			let mut target_rate_bps = smulbb(n_bits, if control.payload_size_ms == 10 { 100 } else { 50 });
			// Pay back some of the bits earlier frames and packets overspent.
			target_rate_bps -= self.n_bits_exceeded * 1000 / BITRESERVOIR_DECAY_TIME_MS;
			if let Some(range) = range.as_deref()
				&& channels[0].n_frames_encoded > 0
			{
				let bits_balance =
					range.tell() as i32 - self.n_bits_used_lbrr - n_bits * channels[0].n_frames_encoded as i32;
				target_rate_bps -= bits_balance * 1000 / BITRESERVOIR_DECAY_TIME_MS;
			}
			// Never above the input rate.
			target_rate_bps = limit(target_rate_bps, control.bit_rate, 5000);

			let mut ms_target_rates_bps = [0; 2];
			let frame_ix = channels[0].n_frames_encoded;
			if internal == 2 {
				let [mid, side] = &mut *channels;
				let frame_length = mid.config.frame_length;
				self.stereo.lr_to_ms(
					&mut mid.input_buf[..frame_length + 2],
					&mut side.input_buf[..frame_length + 2],
					frame_ix,
					&mut ms_target_rates_bps,
					target_rate_bps,
					mid.speech_activity_q8,
					control.to_mono,
					mid.config.fs_khz,
					frame_length,
				);
				if !self.stereo.mid_only_flags[frame_ix] {
					// The first side frame after mid-only frames starts the side channel afresh.
					if self.prev_decode_only_middle {
						side.shape = ShapeState::default();
						side.nsq = nsq::State::new();
						side.prev_nlsfq_q15 = [0; MAX_LPC_ORDER];
						side.lp.in_lp_state = [0; 2];
						side.prev_lag = 100;
						side.nsq.lag_prev = 100;
						side.shape.last_gain_index = 10;
						side.prev_signal_type = SignalType::Inactive;
						side.nsq.prev_gain_q16 = 65536;
						side.first_frame_after_reset = true;
					}
					frame::encode_do_vad(side, activity);
				} else {
					side.vad_flags[frame_ix] = false;
				}
				if let Some(range) = range.as_deref_mut() {
					stereo::encode_pred(range, &self.stereo.pred_ix[frame_ix]);
					if !side.vad_flags[frame_ix] {
						stereo::encode_mid_only(range, self.stereo.mid_only_flags[frame_ix]);
					}
				}
			} else {
				// Carry the two samples of history the stereo conversion would.
				let mid = &mut channels[0];
				let frame_length = mid.config.frame_length;
				mid.input_buf[..2].copy_from_slice(&self.stereo.s_mid);
				self.stereo
					.s_mid
					.copy_from_slice(&mid.input_buf[frame_length..frame_length + 2]);
			}
			frame::encode_do_vad(&mut channels[0], activity);

			for n in 0..internal {
				let mut max_bits = control.max_bits;
				if tot_blocks == 2 && curr_block == 0 {
					max_bits = max_bits * 3 / 5;
				} else if tot_blocks == 3 {
					if curr_block == 0 {
						max_bits = max_bits * 2 / 5;
					} else if curr_block == 1 {
						max_bits = max_bits * 3 / 4;
					}
				}
				let mut use_cbr = control.use_cbr && curr_block == tot_blocks - 1;

				let channel_rate_bps = if internal == 1 {
					target_rate_bps
				} else {
					if n == 0 && ms_target_rates_bps[1] > 0 {
						use_cbr = false;
						// Give the mid channel up to half the frame's bits.
						max_bits -= control.max_bits / (tot_blocks * 2);
					}
					ms_target_rates_bps[n]
				};

				if channel_rate_bps > 0 {
					control::control_snr(&mut channels[n], channel_rate_bps);
					// The mid channel was counted already, so the side channel's first frame is
					// at 1.
					let coding = if channels[0].n_frames_encoded as i32 - n as i32 <= 0 {
						Coding::Independent
					} else if n > 0 && self.prev_decode_only_middle {
						// A skipped side frame leaves the LTP state well-defined.
						Coding::IndependentNoLtpScaling
					} else {
						Coding::Conditional
					};
					n_bytes_out =
						frame::encode_frame(&mut channels[n], range.as_deref_mut(), coding, max_bits, use_cbr);
				}
				let ch = &mut channels[n];
				ch.controlled_since_last_payload = false;
				ch.input_buf_ix = 0;
				ch.n_frames_encoded += 1;
			}
			self.prev_decode_only_middle = self.stereo.mid_only_flags[channels[0].n_frames_encoded - 1];

			if n_bytes_out > 0 && channels[0].n_frames_encoded == n_frames_per_packet {
				// Patch the VAD and LBRR flags into the start of the payload.
				let mut flags = 0u32;
				for ch in &channels[..internal] {
					for &vad in &ch.vad_flags[..ch.config.n_frames_per_packet] {
						flags = (flags << 1) | u32::from(vad);
					}
					flags = (flags << 1) | u32::from(ch.lbrr_flag);
				}
				if let Some(range) = range.as_deref_mut() {
					range.patch_initial_bits(flags as u8, ((n_frames_per_packet + 1) * internal) as u32);
				}

				// Send nothing if every channel is in DTX.
				if channels[0].in_dtx && (internal == 1 || channels[1].in_dtx) {
					n_bytes_out = 0;
				}

				self.n_bits_exceeded += n_bytes_out as i32 * 8;
				self.n_bits_exceeded -= control.bit_rate * control.payload_size_ms / 1000;
				self.n_bits_exceeded = limit(self.n_bits_exceeded, 0, 10000);

				// Allow switching bandwidth at low activity, more readily the longer it was not.
				let speech_act_thr_for_switch_q8 = smlawb(
					SPEECH_ACTIVITY_DTX_THRES_Q8,
					SWITCH_THRES_SLOPE_Q24,
					self.time_since_switch_allowed_ms,
				);
				if channels[0].speech_activity_q8 < speech_act_thr_for_switch_q8 {
					self.allow_bandwidth_switch = true;
					self.time_since_switch_allowed_ms = 0;
				} else {
					self.allow_bandwidth_switch = false;
					self.time_since_switch_allowed_ms += control.payload_size_ms;
				}
			}

			if n_samples_in == 0 {
				break;
			}
			curr_block += 1;
		}

		self.n_prev_channels_internal = internal;

		let mid = &self.channels[0];
		control.allow_bandwidth_switch = self.allow_bandwidth_switch;
		control.in_wb_mode_without_variable_lp = mid.config.fs_khz == 16 && mid.lp.mode == 0;
		control.internal_sample_rate = smulbb(mid.config.fs_khz as i32, 1000);
		control.stereo_width_q14 = if control.to_mono {
			0
		} else {
			self.stereo.smth_width_q14.into()
		};
		if let Some((payload_size_ms, complexity)) = saved_control {
			control.payload_size_ms = payload_size_ms;
			control.complexity = complexity;
			for ch in &mut self.channels[..internal] {
				ch.controlled_since_last_payload = false;
				ch.prefill = false;
			}
		}

		let indices = &self.channels[0].indices;
		control.signal_type = indices.signal_type;
		control.offset = QUANTIZATION_OFFSETS_Q10[indices.signal_type.voiced_index()][indices.quant_offset_type].into();
		Ok(n_bytes_out)
	}
}

/// `FLOAT2INT16`, which float builds use as `RES2INT16`: scale, clamp, and round to even.
fn res2int16(x: f32) -> i16 {
	let x = x * CELT_SIG_SCALE;
	let x = if x > -32768.0 { x } else { -32768.0 };
	let x = if x < 32767.0 { x } else { 32767.0 };
	float2int(x) as i16
}

/// `silk_resampler`: resample `input` into the channel's input buffer, after the samples it
/// already holds.
fn resample(ch: &mut Channel, input: &[i16]) -> Result<(), Error> {
	let n_out = input.len() * ch.config.fs_khz * 1000 / ch.api_fs_hz as usize;
	let start = ch.input_buf_ix + 2;
	let resampler = ch.resampler.as_mut().ok_or(Error::Internal)?;
	resampler.process(&mut ch.input_buf[start..start + n_out], input);
	Ok(())
}
