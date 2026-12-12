//! The Opus encoder's tonality and music/speech analysis, from libopus 1.6.1's src/analysis.c
//! and the float `downmix_float` from src/opus_encoder.c.
//! Copyright (c) 2011 Xiph.Org Foundation.
//!
//! The analysis runs on a 24 kHz downmix in 20 ms frames with 10 ms of lookahead, keeping a
//! ring of per-frame results that the encoder reads back frame by frame.
#![expect(
	clippy::excessive_precision,
	reason = "float literals are kept exactly as libopus prints them"
)]

use std::f64::consts::PI;

use super::mlp::MAX_NEURONS;
use super::mlp_data::{LAYER0, LAYER1, LAYER2};
use crate::safe::celt::math::{max, min, sqrt};
use crate::safe::celt::{Analysis, Cpx, FFT_STATES, fft};
use crate::safe::math::{CELT_SIG_SCALE, float2int};

const NB_FRAMES: usize = 8;
const NB_TBANDS: usize = 18;
/// 30 ms at 24 kHz.
const ANALYSIS_BUF_SIZE: usize = 720;
/// Past this, the frame count no longer matters.
const ANALYSIS_COUNT_MAX: i32 = 10000;
const DETECT_SIZE: i32 = 100;
const TRANSITION_PENALTY: f32 = 10.0;
const NB_TONAL_SKIP_BANDS: usize = 9;
const LEAKAGE_OFFSET: f32 = 2.5;
const LEAKAGE_SLOPE: f32 = 2.0;
/// The bands CELT takes leakage boosts for.
const LEAK_BANDS: usize = 19;
/// libopus's rounded log2(e), which differs from the exact constant.
#[expect(clippy::approx_constant, reason = "libopus's rounded value")]
const LOG2_E: f32 = 1.442695;
/// The most samples one downmix produces before resampling: 20 ms at 48 kHz.
const MAX_DOWNMIX: usize = 960;

/// The first 8 rows of a 16-point DCT-II.
const DCT_TABLE: [f32; 128] = [
	0.250000, 0.250000, 0.250000, 0.250000, 0.250000, 0.250000, 0.250000, 0.250000, 0.250000, 0.250000, 0.250000,
	0.250000, 0.250000, 0.250000, 0.250000, 0.250000, 0.351851, 0.338330, 0.311806, 0.273300, 0.224292, 0.166664,
	0.102631, 0.034654, -0.034654, -0.102631, -0.166664, -0.224292, -0.273300, -0.311806, -0.338330, -0.351851,
	0.346760, 0.293969, 0.196424, 0.068975, -0.068975, -0.196424, -0.293969, -0.346760, -0.346760, -0.293969,
	-0.196424, -0.068975, 0.068975, 0.196424, 0.293969, 0.346760, 0.338330, 0.224292, 0.034654, -0.166664, -0.311806,
	-0.351851, -0.273300, -0.102631, 0.102631, 0.273300, 0.351851, 0.311806, 0.166664, -0.034654, -0.224292, -0.338330,
	0.326641, 0.135299, -0.135299, -0.326641, -0.326641, -0.135299, 0.135299, 0.326641, 0.326641, 0.135299, -0.135299,
	-0.326641, -0.326641, -0.135299, 0.135299, 0.326641, 0.311806, 0.034654, -0.273300, -0.338330, -0.102631, 0.224292,
	0.351851, 0.166664, -0.166664, -0.351851, -0.224292, 0.102631, 0.338330, 0.273300, -0.034654, -0.311806, 0.293969,
	-0.068975, -0.346760, -0.196424, 0.196424, 0.346760, 0.068975, -0.293969, -0.293969, 0.068975, 0.346760, 0.196424,
	-0.196424, -0.346760, -0.068975, 0.293969, 0.273300, -0.166664, -0.338330, 0.034654, 0.351851, 0.102631, -0.311806,
	-0.224292, 0.224292, 0.311806, -0.102631, -0.351851, -0.034654, 0.338330, 0.166664, -0.273300,
];

/// The rising half of the 480-sample analysis window.
const ANALYSIS_WINDOW: [f32; 240] = [
	0.000043, 0.000171, 0.000385, 0.000685, 0.001071, 0.001541, 0.002098, 0.002739, 0.003466, 0.004278, 0.005174,
	0.006156, 0.007222, 0.008373, 0.009607, 0.010926, 0.012329, 0.013815, 0.015385, 0.017037, 0.018772, 0.020590,
	0.022490, 0.024472, 0.026535, 0.028679, 0.030904, 0.033210, 0.035595, 0.038060, 0.040604, 0.043227, 0.045928,
	0.048707, 0.051564, 0.054497, 0.057506, 0.060591, 0.063752, 0.066987, 0.070297, 0.073680, 0.077136, 0.080665,
	0.084265, 0.087937, 0.091679, 0.095492, 0.099373, 0.103323, 0.107342, 0.111427, 0.115579, 0.119797, 0.124080,
	0.128428, 0.132839, 0.137313, 0.141849, 0.146447, 0.151105, 0.155823, 0.160600, 0.165435, 0.170327, 0.175276,
	0.180280, 0.185340, 0.190453, 0.195619, 0.200838, 0.206107, 0.211427, 0.216797, 0.222215, 0.227680, 0.233193,
	0.238751, 0.244353, 0.250000, 0.255689, 0.261421, 0.267193, 0.273005, 0.278856, 0.284744, 0.290670, 0.296632,
	0.302628, 0.308658, 0.314721, 0.320816, 0.326941, 0.333097, 0.339280, 0.345492, 0.351729, 0.357992, 0.364280,
	0.370590, 0.376923, 0.383277, 0.389651, 0.396044, 0.402455, 0.408882, 0.415325, 0.421783, 0.428254, 0.434737,
	0.441231, 0.447736, 0.454249, 0.460770, 0.467298, 0.473832, 0.480370, 0.486912, 0.493455, 0.500000, 0.506545,
	0.513088, 0.519630, 0.526168, 0.532702, 0.539230, 0.545751, 0.552264, 0.558769, 0.565263, 0.571746, 0.578217,
	0.584675, 0.591118, 0.597545, 0.603956, 0.610349, 0.616723, 0.623077, 0.629410, 0.635720, 0.642008, 0.648271,
	0.654508, 0.660720, 0.666903, 0.673059, 0.679184, 0.685279, 0.691342, 0.697372, 0.703368, 0.709330, 0.715256,
	0.721144, 0.726995, 0.732807, 0.738579, 0.744311, 0.750000, 0.755647, 0.761249, 0.766807, 0.772320, 0.777785,
	0.783203, 0.788573, 0.793893, 0.799162, 0.804381, 0.809547, 0.814660, 0.819720, 0.824724, 0.829673, 0.834565,
	0.839400, 0.844177, 0.848895, 0.853553, 0.858151, 0.862687, 0.867161, 0.871572, 0.875920, 0.880203, 0.884421,
	0.888573, 0.892658, 0.896677, 0.900627, 0.904508, 0.908321, 0.912063, 0.915735, 0.919335, 0.922864, 0.926320,
	0.929703, 0.933013, 0.936248, 0.939409, 0.942494, 0.945503, 0.948436, 0.951293, 0.954072, 0.956773, 0.959396,
	0.961940, 0.964405, 0.966790, 0.969096, 0.971321, 0.973465, 0.975528, 0.977510, 0.979410, 0.981228, 0.982963,
	0.984615, 0.986185, 0.987671, 0.989074, 0.990393, 0.991627, 0.992778, 0.993844, 0.994826, 0.995722, 0.996534,
	0.997261, 0.997902, 0.998459, 0.998929, 0.999315, 0.999615, 0.999829, 0.999957, 1.000000,
];

/// Band edges in 50 Hz bins of the 24 kHz spectrum.
const TBANDS: [usize; NB_TBANDS + 1] = [
	4, 8, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 80, 96, 112, 136, 160, 192, 240,
];

const STD_FEATURE_BIAS: [f32; 9] = [
	5.684947, 3.475288, 1.770634, 1.599784, 3.773215, 2.163313, 1.260756, 1.116868, 1.918795,
];

/// libopus's `AnalysisInfo`: what the analysis found in one frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Info {
	pub valid: bool,
	pub tonality: f32,
	pub tonality_slope: f32,
	pub noisiness: f32,
	pub activity: f32,
	pub music_prob: f32,
	pub music_prob_min: f32,
	pub music_prob_max: f32,
	/// The last of the 20 bands with signal worth coding, 0 for none.
	pub bandwidth: i32,
	pub activity_probability: f32,
	pub max_pitch_ratio: f32,
	pub leak_boost: [u8; LEAK_BANDS],
}

impl Info {
	/// What the CELT encoder takes from a valid analysis.
	pub fn celt(&self) -> Analysis {
		Analysis {
			tonality: self.tonality,
			tonality_slope: self.tonality_slope,
			activity: self.activity,
			bandwidth: self.bandwidth as usize,
			max_pitch_ratio: self.max_pitch_ratio,
			leak_boost: self.leak_boost,
		}
	}
}

/// libopus's `TonalityAnalysisState`.
pub(crate) struct Tonality {
	rate: i32,
	angle: [f32; 240],
	d_angle: [f32; 240],
	d2_angle: [f32; 240],
	inmem: [f32; ANALYSIS_BUF_SIZE],
	/// Usable samples in `inmem`.
	mem_fill: usize,
	prev_band_tonality: [f32; NB_TBANDS],
	prev_tonality: f32,
	prev_bandwidth: i32,
	e: [[f32; NB_TBANDS]; NB_FRAMES],
	log_e: [[f32; NB_TBANDS]; NB_FRAMES],
	low_e: [f32; NB_TBANDS],
	high_e: [f32; NB_TBANDS],
	mean_e: [f32; NB_TBANDS + 1],
	mem: [f32; 32],
	cmean: [f32; 8],
	std: [f32; 9],
	e_tracker: f32,
	low_e_count: f32,
	e_count: usize,
	count: i32,
	analysis_offset: i32,
	write_pos: i32,
	read_pos: i32,
	read_subframe: i32,
	hp_ener_accum: f32,
	initialized: bool,
	rnn_state: [f32; MAX_NEURONS],
	downmix_state: [f32; 3],
	info: [Info; DETECT_SIZE as usize],
}

/// Where [`Tonality::get_info`] reads next, which the encoder rewinds to read a multi-frame
/// packet's analysis one frame at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReadPosition {
	pos: i32,
	subframe: i32,
}

impl Tonality {
	/// `tonality_analysis_init` for input at `rate` Hz.
	pub fn new(rate: i32) -> Self {
		Self {
			rate,
			angle: [0.0; 240],
			d_angle: [0.0; 240],
			d2_angle: [0.0; 240],
			inmem: [0.0; ANALYSIS_BUF_SIZE],
			mem_fill: 0,
			prev_band_tonality: [0.0; NB_TBANDS],
			prev_tonality: 0.0,
			prev_bandwidth: 0,
			e: [[0.0; NB_TBANDS]; NB_FRAMES],
			log_e: [[0.0; NB_TBANDS]; NB_FRAMES],
			low_e: [0.0; NB_TBANDS],
			high_e: [0.0; NB_TBANDS],
			mean_e: [0.0; NB_TBANDS + 1],
			mem: [0.0; 32],
			cmean: [0.0; 8],
			std: [0.0; 9],
			e_tracker: 0.0,
			low_e_count: 0.0,
			e_count: 0,
			count: 0,
			analysis_offset: 0,
			write_pos: 0,
			read_pos: 0,
			read_subframe: 0,
			hp_ener_accum: 0.0,
			initialized: false,
			rnn_state: [0.0; MAX_NEURONS],
			downmix_state: [0.0; 3],
			info: [Info::default(); DETECT_SIZE as usize],
		}
	}

	/// `tonality_analysis_reset`: forget everything, as at a discontinuity.
	pub fn reset(&mut self) {
		*self = Self::new(self.rate);
	}

	/// Whether any analysis ran since the last reset.
	pub fn initialized(&self) -> bool {
		self.initialized
	}

	/// Where the next [`Tonality::get_info`] reads.
	pub fn read_position(&self) -> ReadPosition {
		ReadPosition {
			pos: self.read_pos,
			subframe: self.read_subframe,
		}
	}

	/// Rewind to a position [`Tonality::read_position`] returned.
	pub fn set_read_position(&mut self, position: ReadPosition) {
		self.read_pos = position.pos;
		self.read_subframe = position.subframe;
	}

	/// `run_analysis`: analyze the new part of `pcm`, `analysis_frame_size` interleaved samples
	/// of each of `channels` channels at `rate` Hz, then return the analysis of the next
	/// `frame_size` samples. `c1` and `c2` pick the channels to downmix, with a `c2` of -2
	/// for all of them and -1 for only `c1`.
	#[expect(clippy::too_many_arguments, reason = "mirrors libopus's run_analysis")]
	pub fn run(
		&mut self,
		pcm: &[f32],
		analysis_frame_size: usize,
		frame_size: usize,
		c1: i32,
		c2: i32,
		channels: usize,
		rate: i32,
		lsb_depth: i32,
	) -> Info {
		let input = Downmix { pcm, c1, c2, channels };
		let mut analysis_frame_size = analysis_frame_size as i32;
		analysis_frame_size -= analysis_frame_size & 1;
		// Avoid wrapping around the ring of results.
		analysis_frame_size = ((DETECT_SIZE - 5) * rate / 50).min(analysis_frame_size);

		let mut pcm_len = analysis_frame_size - self.analysis_offset;
		let mut offset = self.analysis_offset;
		while pcm_len > 0 {
			self.analyze(&input, (rate / 50).min(pcm_len), offset, lsb_depth);
			offset += rate / 50;
			pcm_len -= rate / 50;
		}
		self.analysis_offset = analysis_frame_size - frame_size as i32;

		self.get_info(frame_size)
	}

	/// `tonality_get_info`: the analysis of the next `len` samples, smoothed over its
	/// neighbors, with the music probability thresholds for switching modes.
	pub fn get_info(&mut self, len: usize) -> Info {
		let len = len as i32;
		let mut pos = self.read_pos;
		let mut curr_lookahead = self.write_pos - self.read_pos;
		if curr_lookahead < 0 {
			curr_lookahead += DETECT_SIZE;
		}

		self.read_subframe += len / (self.rate / 400);
		while self.read_subframe >= 8 {
			self.read_subframe -= 8;
			self.read_pos += 1;
		}
		if self.read_pos >= DETECT_SIZE {
			self.read_pos -= DETECT_SIZE;
		}

		// On long frames, look at the second analysis window rather than the first.
		if len > self.rate / 50 && pos != self.write_pos {
			pos += 1;
			if pos == DETECT_SIZE {
				pos = 0;
			}
		}
		if pos == self.write_pos {
			pos -= 1;
		}
		if pos < 0 {
			pos = DETECT_SIZE - 1;
		}
		let pos0 = pos;
		let at = |pos: i32| &self.info[pos as usize];
		let mut info = *at(pos);
		if !info.valid {
			return info;
		}
		let mut tonality_max = info.tonality;
		let mut tonality_avg = info.tonality;
		let mut tonality_count = 1;
		// Take the widest bandwidth of the neighboring frames, to be safe.
		let mut bandwidth_span = 6;
		// Look ahead for a tone, if possible, to make up for the tone detector's delay.
		for _ in 0..3 {
			pos += 1;
			if pos == DETECT_SIZE {
				pos = 0;
			}
			if pos == self.write_pos {
				break;
			}
			tonality_max = max(tonality_max, at(pos).tonality);
			tonality_avg += at(pos).tonality;
			tonality_count += 1;
			info.bandwidth = info.bandwidth.max(at(pos).bandwidth);
			bandwidth_span -= 1;
		}
		pos = pos0;
		for _ in 0..bandwidth_span {
			pos -= 1;
			if pos < 0 {
				pos = DETECT_SIZE - 1;
			}
			if pos == self.write_pos {
				break;
			}
			info.bandwidth = info.bandwidth.max(at(pos).bandwidth);
		}
		info.tonality = max(tonality_avg / tonality_count as f32, tonality_max - 0.2);

		let mut mpos = pos0;
		let mut vpos = pos0;
		// With enough lookahead, make up for the music probability's delay of about 5
		// frames and the activity probability's of 1.
		if curr_lookahead > 15 {
			mpos += 5;
			if mpos >= DETECT_SIZE {
				mpos -= DETECT_SIZE;
			}
			vpos += 1;
			if vpos >= DETECT_SIZE {
				vpos -= DETECT_SIZE;
			}
		}

		// The thresholds at which switching now, rather than at any later frame in the
		// lookahead, costs least: switching costs TRANSITION_PENALTY times the activity at
		// the switch, and each frame spent in the wrong mode its activity times its distance
		// from the threshold. music_prob_min is the threshold for switching from speech to
		// music, music_prob_max the one for switching back.
		let mut prob_min = 1.0f32;
		let mut prob_max = 0.0f32;
		let vad_prob = at(vpos).activity_probability;
		let mut prob_count = max(0.1, vad_prob);
		let mut prob_avg = max(0.1, vad_prob) * at(mpos).music_prob;
		loop {
			mpos += 1;
			if mpos == DETECT_SIZE {
				mpos = 0;
			}
			if mpos == self.write_pos {
				break;
			}
			vpos += 1;
			if vpos == DETECT_SIZE {
				vpos = 0;
			}
			if vpos == self.write_pos {
				break;
			}
			let pos_vad = at(vpos).activity_probability;
			prob_min = min(
				(prob_avg - TRANSITION_PENALTY * (vad_prob - pos_vad)) / prob_count,
				prob_min,
			);
			prob_max = max(
				(prob_avg + TRANSITION_PENALTY * (vad_prob - pos_vad)) / prob_count,
				prob_max,
			);
			prob_count += max(0.1, pos_vad);
			prob_avg += max(0.1, pos_vad) * at(mpos).music_prob;
		}
		info.music_prob = prob_avg / prob_count;
		prob_min = min(prob_avg / prob_count, prob_min);
		prob_max = max(prob_avg / prob_count, prob_max);
		prob_min = max(prob_min, 0.0);
		prob_max = min(prob_max, 1.0);

		// Without enough lookahead, look at the past too.
		if curr_lookahead < 10 {
			let mut pmin = prob_min;
			let mut pmax = prob_max;
			pos = pos0;
			for _ in 0..(self.count - 1).min(15) {
				pos -= 1;
				if pos < 0 {
					pos = DETECT_SIZE - 1;
				}
				pmin = min(pmin, at(pos).music_prob);
				pmax = max(pmax, at(pos).music_prob);
			}
			// Bias against switching on active audio.
			pmin = max(0.0, pmin - 0.1 * vad_prob);
			pmax = min(1.0, pmax + 0.1 * vad_prob);
			prob_min += (1.0 - 0.1 * curr_lookahead as f32) * (pmin - prob_min);
			prob_max += (1.0 - 0.1 * curr_lookahead as f32) * (pmax - prob_max);
		}
		info.music_prob_min = prob_min;
		info.music_prob_max = prob_max;
		info
	}

	/// `tonality_analysis`: buffer `len` more samples from `offset` at the input rate, and
	/// analyze a frame once 30 ms are buffered.
	fn analyze(&mut self, input: &Downmix, len: i32, offset: i32, lsb_depth: i32) {
		const N: usize = 480;
		const N2: usize = 240;
		// C computes these in double.
		let pi4 = (PI * PI * PI * PI) as f32;
		let half_over_pi = (0.5 / PI) as f32;

		if !self.initialized {
			self.mem_fill = 240;
			self.initialized = true;
		}
		let alpha = 1.0 / (10.min(1 + self.count)) as f32;
		let alpha_e = 1.0 / (25.min(1 + self.count)) as f32;
		// The noise floor's decay for bandwidth detection: -2.2 dB/second.
		let mut alpha_e2 = 1.0 / (100.min(1 + self.count)) as f32;
		if self.count <= 1 {
			alpha_e2 = 1.0;
		}

		// To 24 kHz.
		let (len, offset) = match self.rate {
			48000 => (len / 2, offset / 2),
			16000 => (3 * len / 2, 3 * offset / 2),
			_ => (len, offset),
		};

		let fill = ANALYSIS_BUF_SIZE - self.mem_fill;
		self.hp_ener_accum += downmix_and_resample(
			input,
			&mut self.inmem[self.mem_fill..],
			&mut self.downmix_state,
			(len as usize).min(fill),
			offset,
			self.rate,
		);
		if self.mem_fill + (len as usize) < ANALYSIS_BUF_SIZE {
			// Not enough to analyze yet.
			self.mem_fill += len as usize;
			return;
		}
		let hp_ener = self.hp_ener_accum;
		let slot = self.write_pos as usize;
		self.write_pos += 1;
		if self.write_pos >= DETECT_SIZE {
			self.write_pos -= DETECT_SIZE;
		}

		let is_silence = is_silence(&self.inmem, lsb_depth);

		let mut fft_in = [Cpx::default(); N];
		for (i, &w) in ANALYSIS_WINDOW.iter().enumerate() {
			fft_in[i].r = w * self.inmem[i];
			fft_in[i].i = w * self.inmem[N2 + i];
			fft_in[N - i - 1].r = w * self.inmem[N - i - 1];
			fft_in[N - i - 1].i = w * self.inmem[N + N2 - i - 1];
		}
		self.inmem.copy_within(ANALYSIS_BUF_SIZE - 240.., 0);
		let remaining = len - fill as i32;
		self.hp_ener_accum = downmix_and_resample(
			input,
			&mut self.inmem[240..],
			&mut self.downmix_state,
			remaining as usize,
			offset + fill as i32,
			self.rate,
		);
		self.mem_fill = 240 + remaining as usize;
		if is_silence {
			// Repeat the previous analysis.
			let mut prev_pos = self.write_pos - 2;
			if prev_pos < 0 {
				prev_pos += DETECT_SIZE;
			}
			self.info[slot] = self.info[prev_pos as usize];
			return;
		}
		let mut out = [Cpx::default(); N];
		fft(&FFT_STATES[0], &fft_in, &mut out);
		// NaN input makes the whole output NaN, so one value tells.
		if out[0].r.is_nan() {
			self.info[slot].valid = false;
			return;
		}

		let mut tonality = [0.0f32; 240];
		let mut noisiness = [0.0f32; 240];
		let mut tonality2 = [0.0f32; 240];
		for i in 1..N2 {
			let x1r = out[i].r + out[N - i].r;
			let x1i = out[i].i - out[N - i].i;
			let x2r = out[i].i + out[N - i].i;
			let x2i = out[N - i].r - out[i].r;

			let angle = half_over_pi * fast_atan2f(x1i, x1r);
			let d_angle = angle - self.angle[i];
			let d2_angle = d_angle - self.d_angle[i];

			let angle2 = half_over_pi * fast_atan2f(x2i, x2r);
			let d_angle2 = angle2 - angle;
			let d2_angle2 = d_angle2 - d_angle;

			let mut mod1 = d2_angle - float2int(d2_angle) as f32;
			noisiness[i] = mod1.abs();
			mod1 *= mod1;
			mod1 *= mod1;

			let mut mod2 = d2_angle2 - float2int(d2_angle2) as f32;
			noisiness[i] += mod2.abs();
			mod2 *= mod2;
			mod2 *= mod2;

			let avg_mod = 0.25 * (self.d2_angle[i] + mod1 + 2.0 * mod2);
			// This adds 2 frames of delay to the detection.
			tonality[i] = 1.0 / (1.0 + 40.0 * 16.0 * pi4 * avg_mod) - 0.015;
			// No delay, but less reliable.
			tonality2[i] = 1.0 / (1.0 + 40.0 * 16.0 * pi4 * mod2) - 0.015;

			self.angle[i] = angle2;
			self.d_angle[i] = d_angle2;
			self.d2_angle[i] = mod2;
		}
		for i in 2..N2 - 1 {
			let tt = min(tonality2[i], max(tonality2[i - 1], tonality2[i + 1]));
			tonality[i] = 0.9 * max(tonality[i], tt - 0.1);
		}
		let mut frame_tonality = 0.0f32;
		let mut max_frame_tonality = 0.0f32;
		self.info[slot].activity = 0.0;
		let mut frame_noisiness = 0.0f32;
		let mut frame_stationarity = 0.0f32;
		if self.count == 0 {
			self.low_e = [1e10; NB_TBANDS];
			self.high_e = [-1e10; NB_TBANDS];
		}
		let mut relative_e = 0.0f32;
		let mut frame_loudness = 0.0f32;
		let bin_energy = |i: usize| {
			out[i].r * out[i].r + out[N - i].r * out[N - i].r + out[i].i * out[i].i + out[N - i].i * out[N - i].i
		};
		let scale_ener = |e: f32| (1.0f32 / 32768.0 / 32768.0) * e;
		let mut band_log2 = [0.0f32; NB_TBANDS + 1];
		// The first band's energy is special because of DC.
		{
			let x1r = 2.0 * out[0].r;
			let x2r = 2.0 * out[0].i;
			let mut e = x1r * x1r + x2r * x2r;
			for i in 1..4 {
				e += bin_energy(i);
			}
			let e = scale_ener(e);
			band_log2[0] = 0.5 * LOG2_E * ln(e + 1e-10);
		}
		let mut log_e = [0.0f32; NB_TBANDS];
		let mut band_tonality = [0.0f32; NB_TBANDS];
		let mut slope = 0.0f32;
		for b in 0..NB_TBANDS {
			let mut e = 0.0f32;
			let mut te = 0.0f32;
			let mut ne = 0.0f32;
			for i in TBANDS[b]..TBANDS[b + 1] {
				let bin_e = scale_ener(bin_energy(i));
				e += bin_e;
				te += bin_e * max(0.0, tonality[i]);
				ne += bin_e * 2.0 * (0.5 - noisiness[i]);
			}
			// Extreme band energies could cause NaNs later.
			if e >= 1e9 || e.is_nan() {
				self.info[slot].valid = false;
				return;
			}

			self.e[self.e_count][b] = e;
			frame_noisiness += ne / (1e-15 + e);

			frame_loudness += sqrt(e + 1e-10);
			log_e[b] = ln(e + 1e-10);
			band_log2[b + 1] = 0.5 * LOG2_E * ln(e + 1e-10);
			self.log_e[self.e_count][b] = log_e[b];
			if self.count == 0 {
				self.low_e[b] = log_e[b];
				self.high_e[b] = log_e[b];
			}
			// C's 7.5 is a double.
			if f64::from(self.high_e[b]) > f64::from(self.low_e[b]) + 7.5 {
				if self.high_e[b] - log_e[b] > log_e[b] - self.low_e[b] {
					self.high_e[b] -= 0.01;
				} else {
					self.low_e[b] += 0.01;
				}
			}
			if log_e[b] > self.high_e[b] {
				self.high_e[b] = log_e[b];
				self.low_e[b] = max(self.high_e[b] - 15.0, self.low_e[b]);
			} else if log_e[b] < self.low_e[b] {
				self.low_e[b] = log_e[b];
				self.high_e[b] = min(self.low_e[b] + 15.0, self.high_e[b]);
			}
			relative_e += (log_e[b] - self.low_e[b]) / (1e-5 + (self.high_e[b] - self.low_e[b]));

			let mut l1 = 0.0f32;
			let mut l2 = 0.0f32;
			for frame in &self.e {
				l1 += sqrt(frame[b]);
				l2 += frame[b];
			}

			// C's 1e-15 is a double, so the sum and its root are too.
			let mut stationarity = min(0.99, l1 / (1e-15 + f64::from(NB_FRAMES as f32 * l2)).sqrt() as f32);
			stationarity *= stationarity;
			stationarity *= stationarity;
			frame_stationarity += stationarity;
			band_tonality[b] = max(te / (1e-15 + e), stationarity * self.prev_band_tonality[b]);
			frame_tonality += band_tonality[b];
			if b >= NB_TBANDS - NB_TONAL_SKIP_BANDS {
				frame_tonality -= band_tonality[b + NB_TONAL_SKIP_BANDS - NB_TBANDS];
			}
			max_frame_tonality = max(
				max_frame_tonality,
				(1.0 + 0.03 * (b as i32 - NB_TBANDS as i32) as f32) * frame_tonality,
			);
			slope += band_tonality[b] * (b as i32 - 8) as f32;
			self.prev_band_tonality[b] = band_tonality[b];
		}

		let mut leakage_from = [0.0f32; NB_TBANDS + 1];
		let mut leakage_to = [0.0f32; NB_TBANDS + 1];
		leakage_from[0] = band_log2[0];
		leakage_to[0] = band_log2[0] - LEAKAGE_OFFSET;
		for b in 1..NB_TBANDS + 1 {
			let leak_slope = LEAKAGE_SLOPE * (TBANDS[b] - TBANDS[b - 1]) as f32 / 4.0;
			leakage_from[b] = min(leakage_from[b - 1] + leak_slope, band_log2[b]);
			leakage_to[b] = max(leakage_to[b - 1] - leak_slope, band_log2[b] - LEAKAGE_OFFSET);
		}
		for b in (0..NB_TBANDS - 1).rev() {
			let leak_slope = LEAKAGE_SLOPE * (TBANDS[b + 1] - TBANDS[b]) as f32 / 4.0;
			leakage_from[b] = min(leakage_from[b + 1] + leak_slope, leakage_from[b]);
			leakage_to[b] = max(leakage_to[b + 1] - leak_slope, leakage_to[b]);
		}
		const _: () = assert!(NB_TBANDS < LEAK_BANDS);
		for b in 0..LEAK_BANDS {
			self.info[slot].leak_boost[b] = if b < NB_TBANDS + 1 {
				// The boost a weak band needs to overcome the analysis leakage from its
				// louder neighbors, plus the one a loud band needs for its quantization
				// noise leaking into weaker neighbors.
				let boost = max(0.0, leakage_to[b] - band_log2[b])
					+ max(0.0, band_log2[b] - (leakage_from[b] + LEAKAGE_OFFSET));
				// C's .5 is a double.
				255.min((0.5 + f64::from(64.0 * boost)).floor() as i32) as u8
			} else {
				0
			};
		}

		let mut spec_variability = 0.0f32;
		for i in 0..NB_FRAMES {
			let mut mindist = 1e15f32;
			for j in 0..NB_FRAMES {
				let mut dist = 0.0f32;
				for k in 0..NB_TBANDS {
					let tmp = self.log_e[i][k] - self.log_e[j][k];
					dist += tmp * tmp;
				}
				if j != i {
					mindist = min(mindist, dist);
				}
			}
			spec_variability += mindist;
		}
		spec_variability = sqrt(spec_variability / NB_FRAMES as f32 / NB_TBANDS as f32);
		let mut bandwidth_mask = 0.0f32;
		let mut bandwidth = 0;
		let mut max_e = 0.0f32;
		let mut noise_floor = 5.7e-4 / (1 << 0.max(lsb_depth - 8)) as f32;
		noise_floor *= noise_floor;
		let mut below_max_pitch = 0.0f32;
		let mut above_max_pitch = 0.0f32;
		let mut is_masked = [false; NB_TBANDS + 1];
		for b in 0..NB_TBANDS {
			let (band_start, band_end) = (TBANDS[b], TBANDS[b + 1]);
			let mut e = 0.0f32;
			for i in band_start..band_end {
				e += bin_energy(i);
			}
			let e = scale_ener(e);
			max_e = max(max_e, e);
			if band_start < 64 {
				below_max_pitch += e;
			} else {
				above_max_pitch += e;
			}
			self.mean_e[b] = max((1.0 - alpha_e2) * self.mean_e[b], e);
			let em = max(e, self.mean_e[b]);
			// A band is active when it's less than 90 dB below the peak band, the most
			// masking possible, and above the PCM quantization noise. b + 1 because tbands
			// skips the first CELT band.
			let width = (band_end - band_start) as f32;
			if e * 1e9 > max_e && (em > 3.0 * noise_floor * width || e > noise_floor * width) {
				bandwidth = b as i32 + 1;
			}
			let mask = if self.prev_bandwidth > b as i32 { 0.01 } else { 0.05 };
			is_masked[b] = e < mask * bandwidth_mask;
			// A simple follower with a 13 dB/Bark spreading slope.
			bandwidth_mask = max(0.05 * bandwidth_mask, e);
		}
		// The last two bands have only the energy above 12 kHz, where the high-pass leaks
		// some low frequencies, so raise the threshold without cutting off the band.
		if self.rate == 48000 {
			let b = NB_TBANDS;
			let e = hp_ener * (1.0 / (60 * 60) as f32);
			let noise_ratio: f32 = if self.prev_bandwidth == 20 { 10.0 } else { 30.0 };
			above_max_pitch += e;
			self.mean_e[b] = max((1.0 - alpha_e2) * self.mean_e[b], e);
			let em = max(e, self.mean_e[b]);
			if em > 3.0 * noise_ratio * noise_floor * 160.0 || e > noise_ratio * noise_floor * 160.0 {
				bandwidth = 20;
			}
			let mask = if self.prev_bandwidth == 20 { 0.01 } else { 0.05 };
			is_masked[b] = e < mask * bandwidth_mask;
		}
		self.info[slot].max_pitch_ratio = if above_max_pitch > below_max_pitch {
			below_max_pitch / above_max_pitch
		} else {
			1.0
		};
		// Resampling aliasing can leave a little energy in the first band cut, so a masked
		// last band doesn't count.
		if bandwidth == 20 && is_masked[NB_TBANDS] {
			bandwidth -= 2;
		} else if bandwidth > 0 && bandwidth <= NB_TBANDS as i32 && is_masked[bandwidth as usize - 1] {
			bandwidth -= 1;
		}
		if self.count <= 2 {
			bandwidth = 20;
		}
		frame_loudness = 20.0 * f64::from(frame_loudness).log10() as f32;
		self.e_tracker = max(self.e_tracker - 0.003, frame_loudness);
		self.low_e_count *= 1.0 - alpha_e;
		if frame_loudness < self.e_tracker - 30.0 {
			self.low_e_count += alpha_e;
		}

		let mut bfcc = [0.0f32; 8];
		let mut mid_e = [0.0f32; 8];
		for (i, row) in DCT_TABLE.as_chunks::<16>().0.iter().enumerate() {
			let mut sum = 0.0f32;
			for (&d, &l) in row.iter().zip(&log_e) {
				sum += d * l;
			}
			bfcc[i] = sum;
			let mut sum = 0.0f32;
			for ((&d, &h), &l) in row.iter().zip(&self.high_e).zip(&self.low_e) {
				sum += d * 0.5 * (h + l);
			}
			mid_e[i] = sum;
		}

		frame_stationarity /= NB_TBANDS as f32;
		relative_e /= NB_TBANDS as f32;
		if self.count < 10 {
			relative_e = 0.5;
		}
		frame_noisiness /= NB_TBANDS as f32;
		let info = &mut self.info[slot];
		info.activity = frame_noisiness + (1.0 - frame_noisiness) * relative_e;
		frame_tonality = max_frame_tonality / (NB_TBANDS - NB_TONAL_SKIP_BANDS) as f32;
		frame_tonality = max(frame_tonality, self.prev_tonality * 0.8);
		self.prev_tonality = frame_tonality;

		slope /= (8 * 8) as f32;
		info.tonality_slope = slope;

		self.e_count = (self.e_count + 1) % NB_FRAMES;
		self.count = (self.count + 1).min(ANALYSIS_COUNT_MAX);
		info.tonality = frame_tonality;

		let mem = &mut self.mem;
		let mut features = [0.0f32; 25];
		for i in 0..4 {
			features[i] = -0.12299 * (bfcc[i] + mem[i + 24]) + 0.49195 * (mem[i] + mem[i + 16]) + 0.69693 * mem[i + 8]
				- 1.4349 * self.cmean[i];
		}
		for (cmean, &bfcc) in self.cmean[..4].iter_mut().zip(&bfcc) {
			*cmean = (1.0 - alpha) * *cmean + alpha * bfcc;
		}
		for i in 0..4 {
			features[4 + i] = 0.63246 * (bfcc[i] - mem[i + 24]) + 0.31623 * (mem[i] - mem[i + 16]);
		}
		for i in 0..3 {
			features[8 + i] =
				0.53452 * (bfcc[i] + mem[i + 24]) - 0.26726 * (mem[i] + mem[i + 16]) - 0.53452 * mem[i + 8];
		}
		if self.count > 5 {
			for (std, &f) in self.std.iter_mut().zip(&features) {
				*std = (1.0 - alpha) * *std + alpha * f * f;
			}
		}
		for i in 0..4 {
			features[i] = bfcc[i] - mid_e[i];
		}
		for i in 0..8 {
			mem[i + 24] = mem[i + 16];
			mem[i + 16] = mem[i + 8];
			mem[i + 8] = mem[i];
			mem[i] = bfcc[i];
		}
		for i in 0..9 {
			features[11 + i] = sqrt(self.std[i]) - STD_FEATURE_BIAS[i];
		}
		features[18] = spec_variability - 0.78;
		features[20] = info.tonality - 0.154723;
		features[21] = info.activity - 0.724643;
		features[22] = frame_stationarity - 0.743717;
		features[23] = info.tonality_slope + 0.069216;
		features[24] = self.low_e_count - 0.067930;

		let mut layer_out = [0.0f32; MAX_NEURONS];
		let mut frame_probs = [0.0f32; 2];
		LAYER0.compute(&mut layer_out, &features);
		LAYER1.compute(&mut self.rnn_state, &layer_out);
		LAYER2.compute(&mut frame_probs, &self.rnn_state);

		// The probabilities of music and of speech or music rather than noise.
		info.activity_probability = frame_probs[1];
		info.music_prob = frame_probs[0];

		info.bandwidth = bandwidth;
		self.prev_bandwidth = bandwidth;
		info.noisiness = frame_noisiness;
		info.valid = true;

		#[cfg(feature = "ent-dump")]
		eprintln!(
			"tonality_analysis: \
    tonality=0x{:x} tonality_slope=0x{:x} noisiness=0x{:x} activity=0x{:x} music_prob=0x{:x} \
    music_prob_min=0x{:x} music_prob_max=0x{:x} activity_probability=0x{:x} max_pitch_ratio=0x{:x}",
			info.tonality.to_bits(),
			info.tonality_slope.to_bits(),
			info.noisiness.to_bits(),
			info.activity.to_bits(),
			info.music_prob.to_bits(),
			info.music_prob_min.to_bits(),
			info.music_prob_max.to_bits(),
			info.activity_probability.to_bits(),
			info.max_pitch_ratio.to_bits()
		);
	}
}

/// `(float)log(x)`, through double as C computes it.
fn ln(x: f32) -> f32 {
	f64::from(x).ln() as f32
}

/// libopus's `fast_atan2f`, with a maximum error of about 1e-4 radians.
fn fast_atan2f(y: f32, x: f32) -> f32 {
	const A: f32 = 0.43157974;
	const B: f32 = 0.67848403;
	const C: f32 = 0.08595542;
	// C's `(float)PI/2`.
	const E: f32 = std::f32::consts::PI / 2.0;
	let x2 = x * x;
	let y2 = y * y;
	// The answer doesn't matter for very small values.
	if x2 + y2 < 1e-18 {
		return 0.0;
	}
	let sign = |v: f32| if v < 0.0 { -E } else { E };
	if x2 < y2 {
		let den = (y2 + B * x2) * (y2 + C * x2);
		-x * y * (y2 + A * x2) / den + sign(y)
	} else {
		let den = (x2 + B * y2) * (x2 + C * y2);
		x * y * (x2 + A * y2) / den + sign(y) - sign(x * y)
	}
}

/// libopus's float `is_digital_silence` on the analysis buffer, which holds samples scaled
/// by 32768, against a threshold for unscaled ones as C has it.
fn is_silence(pcm: &[f32], lsb_depth: i32) -> bool {
	let mut max_val = 0.0f32;
	let mut min_val = 0.0f32;
	for &x in pcm {
		max_val = max(max_val, x);
		min_val = min(min_val, x);
	}
	max(max_val, -min_val) <= 1.0 / (1i32 << lsb_depth) as f32
}

/// The interleaved input and the channels to mix down from it.
struct Downmix<'a> {
	pcm: &'a [f32],
	c1: i32,
	c2: i32,
	channels: usize,
}

impl Downmix<'_> {
	/// libopus's `downmix_float`: `y.len()` samples from `offset`, at CELT's signal scale.
	fn mix(&self, y: &mut [f32], offset: usize) {
		let channels = self.channels;
		let sample = |j: usize, c: usize| self.pcm[(j + offset) * channels + c] * CELT_SIG_SCALE;
		for (j, y) in y.iter_mut().enumerate() {
			*y = sample(j, self.c1 as usize);
		}
		if self.c2 > -1 {
			for (j, y) in y.iter_mut().enumerate() {
				*y += sample(j, self.c2 as usize);
			}
		} else if self.c2 == -2 {
			for c in 1..channels {
				for (j, y) in y.iter_mut().enumerate() {
					*y += sample(j, c);
				}
			}
		}
		// Cap the signal at +6 dBFS to keep the analysis out of trouble.
		for y in y.iter_mut() {
			*y = y.clamp(-65536.0, 65536.0);
			if y.is_nan() {
				*y = 0.0;
			}
		}
	}
}

/// libopus's `silk_resampler_down2_hp` in a float build: halve the rate of `input` into
/// `out` with a pair of allpass sections, returning the energy of the high band they split
/// off.
fn resample_down2_hp(s: &mut [f32; 3], out: &mut [f32], input: &[f32]) -> f32 {
	let mut hp_ener = 0.0f32;
	for (out, pair) in out.iter_mut().zip(input.as_chunks::<2>().0) {
		// The allpass section for the even sample.
		let in32 = pair[0];
		let y = in32 - s[0];
		let x = 0.6074371 * y;
		let mut out32 = s[0] + x;
		s[0] = in32 + x;
		let mut out32_hp = out32;

		// The allpass section for the odd sample, added to the even one's output.
		let in32 = pair[1];
		let y = in32 - s[1];
		let x = 0.15063 * y;
		out32 += s[1];
		out32 += x;
		s[1] = in32 + x;

		let y = -in32 - s[2];
		let x = 0.15063 * y;
		out32_hp += s[2];
		out32_hp += x;
		s[2] = -in32 + x;

		hp_ener += out32_hp * out32_hp;
		*out = 0.5 * out32;
	}
	hp_ener
}

/// libopus's `downmix_and_resample`: mix down `subframe` samples at 24 kHz from `offset`,
/// both counted at 24 kHz, into `y` at 24 kHz, returning the energy above 12 kHz.
fn downmix_and_resample(
	input: &Downmix,
	y: &mut [f32],
	s: &mut [f32; 3],
	subframe: usize,
	offset: i32,
	rate: i32,
) -> f32 {
	if subframe == 0 {
		return 0.0;
	}
	let (subframe, offset) = match rate {
		48000 => (subframe * 2, offset * 2),
		16000 => (subframe * 2 / 3, offset * 2 / 3),
		24000 => (subframe, offset),
		_ => panic!("the tonality analysis runs at 16, 24, or 48 kHz, not {rate} Hz"),
	};
	let mut tmp = [0.0f32; MAX_DOWNMIX];
	let tmp = &mut tmp[..subframe];
	input.mix(tmp, offset as usize);
	if (input.c2 == -2 && input.channels == 2) || input.c2 > -1 {
		for t in tmp.iter_mut() {
			*t *= 0.5;
		}
	}
	let mut ret = 0.0f32;
	match rate {
		48000 => ret = resample_down2_hp(s, &mut y[..subframe / 2], tmp),
		24000 => y[..subframe].copy_from_slice(tmp),
		_ => {
			// A terrible resampler, usable only because the analysis ignores the aliasing
			// between 8 and 12 kHz. Its high band energy goes unused.
			let mut tmp3x = [0.0f32; 3 * MAX_DOWNMIX / 2];
			let tmp3x = &mut tmp3x[..3 * subframe];
			for (chunk, &t) in tmp3x.as_chunks_mut::<3>().0.iter_mut().zip(tmp.iter()) {
				chunk.fill(t);
			}
			resample_down2_hp(s, &mut y[..3 * subframe / 2], tmp3x);
		}
	}
	ret * (1.0f32 / 32768.0 / 32768.0)
}
