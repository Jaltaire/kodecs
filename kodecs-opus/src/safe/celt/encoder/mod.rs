//! The CELT frame encoder, from libopus's celt/celt_encoder.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2010 Xiph.Org Foundation, and 2008 Gregory Maxwell.

mod analysis;
mod prefilter;

use super::bands::{self, Channels, Coding, Spreading};
use super::comb;
use super::energy;
use super::math;
use super::mdct;
use super::rate;
use super::tables::{PREEMPH, SPREAD_ICDF, TAPSET_ICDF, TF_SELECT_TABLE, TRIM_ICDF};
use super::{
	BANDS, MAX_FRAME, MAX_FRAME_BYTES, MAX_LM, MAX_PERIOD, OVERLAP, SHORT_MDCT_SIZE, SPREAD_AGGRESSIVE, SPREAD_NONE,
	SPREAD_NORMAL,
};
use crate::safe::Error;
use crate::safe::config::SampleRate;
use crate::safe::math::CELT_SIG_SCALE;
use crate::safe::range::{self, BIT_RESOLUTION};

const BITRES: i32 = BIT_RESOLUTION as i32;
/// The bands the tonality analysis reports leakage for.
const LEAK_BANDS: usize = 19;

/// The Opus layer's tonality analysis of a frame, which steers CELT's decisions.
#[derive(Clone, Debug)]
pub(crate) struct Analysis {
	pub tonality: f32,
	pub tonality_slope: f32,
	pub activity: f32,
	/// The last band with signal worth coding.
	pub bandwidth: usize,
	/// How much of the pitch gain to keep, from 0 to 1.
	pub max_pitch_ratio: f32,
	/// Each band's boost for leakage from its neighbors, in 1/64 of a log2 step.
	pub leak_boost: [u8; LEAK_BANDS],
}

/// What SILK coded below a hybrid frame's CELT bands.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SilkInfo {
	/// SILK's signal type, 2 for voiced.
	pub signal_type: i32,
	/// SILK's quantization offset; tonal frames have small ones.
	pub offset: i32,
}

/// The rate the encoder targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bitrate {
	/// Fill each frame's buffer.
	Max,
	/// Bits per second.
	Bits(i32),
}

/// A CELT encoder for one or two channels in the standard 48 kHz mode.
pub(crate) struct Encoder {
	channels: usize,
	stream_channels: usize,
	upsample: usize,
	start: usize,
	end: usize,
	complexity: usize,
	bitrate: Bitrate,
	vbr: bool,
	constrained_vbr: bool,
	/// Expected packet loss, in percent.
	loss_rate: i32,
	/// The input's resolution, in bits.
	lsb_depth: u32,
	disable_inv: bool,
	/// No pitch prefilter.
	disable_pf: bool,
	/// Code every frame's energy without prediction.
	force_intra: bool,

	// Everything below is cleared by a reset.
	analysis: Option<Analysis>,
	silk_info: SilkInfo,
	rng: u32,
	spread_decision: usize,
	delayed_intra: f32,
	spreading: Spreading,
	last_coded_bands: usize,
	prefilter: comb::Filter,
	consec_transient: u32,
	preemph_mem: [f32; 2],
	vbr_reservoir: i32,
	vbr_drift: i32,
	vbr_offset: i32,
	vbr_count: i32,
	overlap_max: f32,
	stereo_saving: f32,
	intensity: usize,
	spec_avg: f32,
	/// The last overlap of each channel's pre-emphasized input.
	in_mem: [[f32; OVERLAP]; 2],
	/// Each channel's input before the prefilter, for its pitch search and history.
	prefilter_mem: [[f32; MAX_PERIOD]; 2],
	old_band_e: [f32; 2 * BANDS],
	old_log_e: [f32; 2 * BANDS],
	old_log_e2: [f32; 2 * BANDS],
	/// The last frame's fine energy quantization error, which biases the next.
	energy_error: [f32; 2 * BANDS],
}

impl Encoder {
	/// An encoder of `channels` channels of input at `rate`.
	pub(crate) fn new(rate: SampleRate, channels: usize) -> Result<Self, Error> {
		if !(1..=2).contains(&channels) {
			return Err(Error::BadArg);
		}
		let upsample = match rate {
			SampleRate::Hz48000 => 1,
			SampleRate::Hz24000 => 2,
			SampleRate::Hz16000 => 3,
			SampleRate::Hz12000 => 4,
			SampleRate::Hz8000 => 6,
		};
		let mut encoder = Self {
			channels,
			stream_channels: channels,
			upsample,
			start: 0,
			end: BANDS,
			complexity: 5,
			bitrate: Bitrate::Max,
			vbr: false,
			constrained_vbr: true,
			loss_rate: 0,
			lsb_depth: 24,
			disable_inv: false,
			disable_pf: false,
			force_intra: false,
			analysis: None,
			silk_info: SilkInfo::default(),
			rng: 0,
			spread_decision: SPREAD_NORMAL,
			delayed_intra: 1.0,
			spreading: Spreading {
				average: 256,
				hf_average: 0,
				tapset: 0,
			},
			last_coded_bands: 0,
			prefilter: comb::Filter::default(),
			consec_transient: 0,
			preemph_mem: [0.0; 2],
			vbr_reservoir: 0,
			vbr_drift: 0,
			vbr_offset: 0,
			vbr_count: 0,
			overlap_max: 0.0,
			stereo_saving: 0.0,
			intensity: 0,
			spec_avg: 0.0,
			in_mem: [[0.0; OVERLAP]; 2],
			prefilter_mem: [[0.0; MAX_PERIOD]; 2],
			old_band_e: [0.0; 2 * BANDS],
			old_log_e: [0.0; 2 * BANDS],
			old_log_e2: [0.0; 2 * BANDS],
			energy_error: [0.0; 2 * BANDS],
		};
		encoder.reset();
		Ok(encoder)
	}

	/// The range coder's state after the last frame, as `OPUS_GET_FINAL_RANGE` reports it.
	pub(crate) fn final_range(&self) -> u32 {
		self.rng
	}

	/// Forget all history.
	pub(crate) fn reset(&mut self) {
		self.analysis = None;
		self.silk_info = SilkInfo::default();
		self.rng = 0;
		self.spread_decision = SPREAD_NORMAL;
		self.delayed_intra = 1.0;
		self.spreading = Spreading {
			average: 256,
			hf_average: 0,
			tapset: 0,
		};
		self.last_coded_bands = 0;
		self.prefilter = comb::Filter::default();
		self.consec_transient = 0;
		self.preemph_mem = [0.0; 2];
		self.vbr_reservoir = 0;
		self.vbr_drift = 0;
		self.vbr_offset = 0;
		self.vbr_count = 0;
		self.overlap_max = 0.0;
		self.stereo_saving = 0.0;
		self.intensity = 0;
		self.spec_avg = 0.0;
		self.in_mem = [[0.0; OVERLAP]; 2];
		self.prefilter_mem = [[0.0; MAX_PERIOD]; 2];
		self.old_band_e = [0.0; 2 * BANDS];
		self.old_log_e = [-28.0; 2 * BANDS];
		self.old_log_e2 = [-28.0; 2 * BANDS];
		self.energy_error = [0.0; 2 * BANDS];
	}

	/// Search harder for better coding, from 0 to 10.
	pub(crate) fn set_complexity(&mut self, complexity: usize) {
		assert!(complexity <= 10, "complexity {complexity} out of range");
		self.complexity = complexity;
	}

	/// Code bands from `start` on, as hybrid frames start above SILK's.
	pub(crate) fn set_start_band(&mut self, start: usize) {
		assert!(start < BANDS, "start band {start} out of range");
		self.start = start;
	}

	/// Code bands below `end`, limiting the bandwidth.
	pub(crate) fn set_end_band(&mut self, end: usize) {
		// libopus also takes 1 and 2, then reads before its band energies in dynamic allocation.
		assert!((3..=BANDS).contains(&end), "end band {end} out of range");
		self.end = end;
	}

	/// The channels to code, which can be one for stereo input.
	pub(crate) fn set_stream_channels(&mut self, channels: usize) {
		assert!((1..=self.channels).contains(&channels), "{channels} stream channels");
		self.stream_channels = channels;
	}

	/// Target `bitrate`, above 500 b/s and capped at 750 kb/s per channel.
	pub(crate) fn set_bitrate(&mut self, bitrate: Bitrate) {
		self.bitrate = match bitrate {
			Bitrate::Max => Bitrate::Max,
			Bitrate::Bits(bits) => {
				assert!(bits > 500, "bitrate {bits} out of range");
				Bitrate::Bits(bits.min(750_000 * self.channels as i32))
			}
		};
	}

	pub(crate) fn set_vbr(&mut self, vbr: bool) {
		self.vbr = vbr;
	}

	/// Keep VBR within a bit reservoir of the bitrate.
	pub(crate) fn set_vbr_constraint(&mut self, constrained: bool) {
		self.constrained_vbr = constrained;
	}

	/// How much of the energy and pitch to predict from earlier frames: none (0), energy
	/// only (1), or both (2).
	pub(crate) fn set_prediction(&mut self, prediction: u32) {
		assert!(prediction <= 2, "prediction {prediction} out of range");
		self.disable_pf = prediction <= 1;
		self.force_intra = prediction == 0;
	}

	/// The input's resolution in bits, below which it counts as silence.
	pub(crate) fn set_lsb_depth(&mut self, depth: u32) {
		assert!((8..=24).contains(&depth), "LSB depth {depth} out of range");
		self.lsb_depth = depth;
	}

	/// The tonality analysis of the next frame, if any.
	pub(crate) fn set_analysis(&mut self, analysis: Option<Analysis>) {
		self.analysis = analysis;
	}

	/// What SILK coded below the next hybrid frame.
	pub(crate) fn set_silk_info(&mut self, info: SilkInfo) {
		self.silk_info = info;
	}

	/// Encode `frame_size` samples per channel of interleaved `pcm` at the input rate into
	/// `enc`, after anything already coded there, filling at most its buffer and 1275
	/// bytes. Returns the finished frame. Panics, where libopus asserts, if what `enc`
	/// already holds overflows the frame's size cap; Opus only puts a hybrid frame's SILK layer and
	/// redundancy signalling there.
	pub(crate) fn encode<'a>(
		&mut self,
		pcm: &[f32],
		frame_size: usize,
		mut enc: range::Encoder<'a>,
	) -> Result<&'a mut [u8], Error> {
		let cc = self.channels;
		let c = self.stream_channels;
		let ci = c as i32;
		let start = self.start;
		let end = self.end;
		if start >= end {
			return Err(Error::BadArg);
		}
		let hybrid = start != 0;
		let upsample = self.upsample;

		let frame_size = frame_size.checked_mul(upsample).ok_or(Error::BadArg)?;
		let lm = (0..=MAX_LM)
			.find(|&lm| SHORT_MDCT_SIZE << lm == frame_size)
			.ok_or(Error::BadArg)?;
		if enc.len() < 2 || pcm.len() < cc * frame_size / upsample {
			return Err(Error::BadArg);
		}
		let m = 1 << lm;
		let n = m * SHORT_MDCT_SIZE;
		if enc.len() > MAX_FRAME_BYTES {
			enc.shrink(MAX_FRAME_BYTES);
		}

		let tell0_frac = enc.tell_frac() as i32;
		let mut tell = enc.tell() as i32;
		let nb_filled_bytes = (tell + 4) >> 3;
		let mut nb_compressed_bytes = enc.len() as i32;
		let vbr_rate;
		let mut effective_bytes;
		match self.bitrate {
			Bitrate::Bits(bitrate) if self.vbr => {
				vbr_rate = bitrate_to_bits(bitrate, frame_size) << BITRES;
				effective_bytes = vbr_rate >> (3 + BITRES);
			}
			bitrate => {
				vbr_rate = 0;
				if let Bitrate::Bits(bitrate) = bitrate {
					let mut tmp = bitrate * frame_size as i32;
					if tell > 1 {
						tmp += tell * 48000;
					}
					nb_compressed_bytes = 2.max(nb_compressed_bytes.min((tmp + 4 * 48000) / (8 * 48000)));
					enc.shrink(nb_compressed_bytes as usize);
				}
				effective_bytes = nb_compressed_bytes - nb_filled_bytes;
			}
		}
		let mut nb_available_bytes = nb_compressed_bytes - nb_filled_bytes;
		let overhead = (40 * ci + 20) * ((400 >> lm) - 50);
		let mut equiv_rate = ((nb_compressed_bytes * 8 * 50) << (3 - lm)) - overhead;
		if let Bitrate::Bits(bitrate) = self.bitrate {
			equiv_rate = equiv_rate.min(bitrate - overhead);
		}

		// The most constrained VBR allows, set up front so bust prevention triggers right.
		if vbr_rate > 0 && self.constrained_vbr {
			let vbr_bound = vbr_rate;
			// At least two bytes for an empty encoder, but none for hybrid.
			let max_allowed = (if tell == 1 { 2 } else { 0 })
				.max((vbr_rate + vbr_bound - self.vbr_reservoir) >> (BITRES + 3))
				.min(nb_available_bytes);
			if max_allowed < nb_available_bytes {
				nb_compressed_bytes = nb_filled_bytes + max_allowed;
				nb_available_bytes = max_allowed;
				enc.shrink(nb_compressed_bytes as usize);
			}
		}
		let mut total_bits = nb_compressed_bytes * 8;
		let eff_end = end.min(BANDS);

		// Each channel's overlap from the last frame, then this frame, pre-emphasized.
		let stride = n + OVERLAP;
		let mut input = [0.0f32; 2 * (MAX_FRAME + OVERLAP)];
		let lead = c * (n - OVERLAP) / upsample;
		let mut sample_max = math::max(self.overlap_max, max_abs(&pcm[..lead]));
		self.overlap_max = max_abs(&pcm[lead..lead + c * OVERLAP / upsample]);
		sample_max = math::max(sample_max, self.overlap_max);
		let mut silence = sample_max <= 1.0 / (1u32 << self.lsb_depth) as f32;
		if tell == 1 {
			enc.bit_logp(silence, 15);
		} else {
			silence = false;
		}
		if silence {
			// VBR needs no more than the minimum.
			if vbr_rate > 0 {
				nb_compressed_bytes = nb_compressed_bytes.min(nb_filled_bytes + 2);
				effective_bytes = nb_compressed_bytes;
				total_bits = nb_compressed_bytes * 8;
				nb_available_bytes = 2;
				enc.shrink(nb_compressed_bytes as usize);
			}
			// Pretend the remaining bits were filled with zeros, as the buffer is.
			tell = nb_compressed_bytes * 8;
			enc.skip_to_end();
		}
		for ch in 0..cc {
			let need_clip = sample_max > 65536.0;
			let channel = &mut input[ch * stride..(ch + 1) * stride];
			preemphasis(
				&pcm[ch..],
				&mut channel[OVERLAP..],
				cc,
				upsample,
				&mut self.preemph_mem[ch],
				need_clip,
			);
			channel[..OVERLAP].copy_from_slice(&self.prefilter_mem[ch][MAX_PERIOD - OVERLAP..]);
		}
		let input = &mut input[..cc * stride];

		let (tone_freq, mut toneishness) = analysis::tone_detect(input, cc, stride);
		let mut transient = false;
		let mut weak_transient = false;
		let mut tf_estimate = 0.0f32;
		let mut tf_chan = 0;
		if self.complexity >= 1 {
			// Keep fricatives' energy stable at low hybrid bitrates, while still coding real
			// transients on vowels (small SILK quantization offsets).
			let allow_weak = hybrid && effective_bytes < 15 && self.silk_info.signal_type != 2;
			let found = analysis::transient_analysis(input, stride, cc, allow_weak, tone_freq, toneishness);
			transient = found.transient;
			weak_transient = found.weak;
			tf_estimate = found.tf_estimate;
			tf_chan = found.tf_chan;
		}
		toneishness = math::min(toneishness, 1.0 - tf_estimate);

		// The pitch period and gain.
		let enabled =
			nb_available_bytes > 12 * ci && !hybrid && !silence && tell + 16 <= total_bits && !self.disable_pf;
		let prefilter_tapset = self.spreading.tapset;
		let pf = self.run_prefilter(
			input,
			cc,
			n,
			&prefilter::Settings {
				tapset: prefilter_tapset,
				enabled,
				tf_estimate,
				available_bytes: nb_available_bytes,
				tone_freq,
				toneishness,
			},
		);
		let pitch_change = (pf.gain > 0.4 || self.prefilter.gain > 0.4)
			&& self.analysis.as_ref().is_none_or(|a| f64::from(a.tonality) > 0.3)
			&& (pf.pitch as f64 > 1.26 * self.prefilter.period as f64
				|| (pf.pitch as f64) < 0.79 * self.prefilter.period as f64);
		if !pf.on {
			if !hybrid && tell + 16 <= total_bits {
				enc.bit_logp(false, 1);
			}
		} else {
			enc.bit_logp(true, 1);
			let pitch = pf.pitch as u32 + 1;
			let octave = math::ilog(pitch) - 5;
			enc.uint(octave, 6);
			enc.bits(pitch - (16 << octave), 4 + octave);
			enc.bits(pf.qg as u32, 3);
			enc.icdf(prefilter_tapset, &TAPSET_ICDF, 2);
		}

		let mut short_blocks = false;
		let mut transient_got_disabled = false;
		if lm > 0 && enc.tell() as i32 + 3 <= total_bits {
			short_blocks = transient;
		} else {
			transient = false;
			transient_got_disabled = true;
		}

		let mut freq = [0.0f32; 2 * MAX_FRAME];
		let mut band_e = [0.0f32; 2 * BANDS];
		let mut band_log_e = [0.0f32; 2 * BANDS];
		let mut band_log_e2 = [0.0f32; 2 * BANDS];
		let mdcts = |short_blocks: bool,
		             freq: &mut [f32; 2 * MAX_FRAME],
		             band_e: &mut [f32; 2 * BANDS],
		             log_e: &mut [f32; 2 * BANDS]| {
			compute_mdcts(short_blocks, input, freq, c, cc, lm, upsample);
			bands::compute_band_energies(freq, band_e, eff_end, c, lm);
			energy::amp2log2(eff_end, end, band_e, log_e, c);
		};
		// Short blocks have less energy than long ones, by half a log2 step per LM.
		let compensate = |log_e: &mut [f32; 2 * BANDS]| {
			for ch in 0..c {
				for e in &mut log_e[ch * BANDS..ch * BANDS + end] {
					*e += 0.5 * lm as f32;
				}
			}
		};
		// From complexity 8, take dynamic allocation's energies from a long MDCT even for
		// short blocks.
		let second_mdct = short_blocks && self.complexity >= 8;
		if second_mdct {
			mdcts(false, &mut freq, &mut band_e, &mut band_log_e2);
			compensate(&mut band_log_e2);
		}
		mdcts(short_blocks, &mut freq, &mut band_e, &mut band_log_e);
		if cc == 2 && c == 1 {
			tf_chan = 0;
		}

		// Temporal VBR.
		let temporal_vbr = {
			let mut follow = -10.0f32;
			let mut frame_avg = 0.0f32;
			let offset = if short_blocks { 0.5 * lm as f32 } else { 0.0 };
			for i in start..end {
				follow = math::max(follow - 1.0, band_log_e[i] - offset);
				if c == 2 {
					follow = math::max(follow, band_log_e[i + BANDS] - offset);
				}
				frame_avg += follow;
			}
			frame_avg /= (end - start) as f32;
			let temporal_vbr = math::min(3.0, math::max(-1.5, frame_avg - self.spec_avg));
			self.spec_avg += 0.02 * temporal_vbr;
			temporal_vbr
		};

		if !second_mdct {
			band_log_e2[..c * BANDS].copy_from_slice(&band_log_e[..c * BANDS]);
		}

		// A last chance to catch a transient the time-domain analysis missed.
		if lm > 0
			&& enc.tell() as i32 + 3 <= total_bits
			&& !transient
			&& self.complexity >= 5
			&& !hybrid
			&& analysis::patch_transient_decision(&band_log_e, &self.old_band_e, start, end, c)
		{
			transient = true;
			short_blocks = true;
			mdcts(true, &mut freq, &mut band_e, &mut band_log_e);
			compensate(&mut band_log_e2);
			tf_estimate = 0.2;
		}
		if lm > 0 && enc.tell() as i32 + 3 <= total_bits {
			enc.bit_logp(transient, 3);
		}

		// Band normalization.
		let mut x = [0.0f32; 2 * MAX_FRAME];
		bands::normalise_bands(&freq, &mut x, &band_e, eff_end, c, m);

		let enable_tf_analysis = effective_bytes >= 15 * ci && !hybrid && self.complexity >= 2 && toneishness < 0.98;
		let boosts = analysis::dynalloc_analysis(&analysis::Dynalloc {
			band_log_e: &band_log_e,
			band_log_e2: &band_log_e2,
			old_band_e: &self.old_band_e,
			start,
			end,
			channels: c,
			lsb_depth: self.lsb_depth,
			transient,
			vbr: self.vbr,
			constrained_vbr: self.constrained_vbr,
			lm,
			effective_bytes,
			analysis: self.analysis.as_ref(),
			tone_freq,
			toneishness,
		});
		let mut offsets = boosts.offsets;

		let mut tf_res = [0; BANDS];
		let tf_select;
		if enable_tf_analysis {
			let lambda = 80.max(20480 / effective_bytes + 2);
			tf_select = analysis::tf_analysis(
				eff_end,
				transient,
				&mut tf_res,
				lambda,
				&x,
				n,
				lm,
				tf_estimate,
				tf_chan,
				&boosts.importance,
			);
			for i in eff_end..end {
				tf_res[i] = tf_res[eff_end - 1];
			}
		} else if hybrid && weak_transient {
			// Time-frequency changes on a long window improve time resolution imperfectly,
			// which keeps weak transients' energy from collapsing at low bitrates.
			tf_res[..end].fill(1);
			tf_select = 0;
		} else if hybrid && effective_bytes < 15 && self.silk_info.signal_type != 2 {
			// Low bitrate hybrid frames get 5 ms time resolution rather than 2.5.
			tf_res[..end].fill(0);
			tf_select = usize::from(transient);
		} else {
			tf_res[..end].fill(i32::from(transient));
			tf_select = 0;
		}

		// Bias stable energies towards the last frame's quantization error, as a constant
		// offset sounds better than fluctuation.
		for ch in 0..c {
			for i in start..end {
				let b = i + ch * BANDS;
				if (band_log_e[b] - self.old_band_e[b]).abs() < 2.0 {
					band_log_e[b] -= 0.25 * self.energy_error[b];
				}
			}
		}
		let mut error = [0.0f32; 2 * BANDS];
		energy::quant_coarse(
			&energy::Coarse {
				start,
				end,
				eff_end,
				band_log_e: &band_log_e,
				budget: total_bits,
				channels: c,
				lm,
				available_bytes: nb_available_bytes,
				force_intra: self.force_intra,
				two_pass: self.complexity >= 4,
				loss_rate: self.loss_rate,
			},
			&mut self.old_band_e,
			&mut error,
			&mut self.delayed_intra,
			&mut enc,
		);
		tf_encode(start, end, transient, &mut tf_res, lm, tf_select, &mut enc);

		if enc.tell() as i32 + 4 <= total_bits {
			self.spread_decision = if hybrid {
				if self.complexity == 0 {
					SPREAD_NONE
				} else if transient {
					SPREAD_NORMAL
				} else {
					SPREAD_AGGRESSIVE
				}
			} else if short_blocks || self.complexity < 3 || nb_available_bytes < 10 * ci {
				if self.complexity == 0 {
					SPREAD_NONE
				} else {
					SPREAD_NORMAL
				}
			} else {
				bands::spreading_decision(
					&x,
					&mut self.spreading,
					self.spread_decision,
					pf.on && !short_blocks,
					eff_end,
					c,
					m,
					&boosts.spread_weight,
				)
			};
			enc.icdf(self.spread_decision, &SPREAD_ICDF, 5);
		} else {
			self.spread_decision = SPREAD_NORMAL;
		}

		// Dynamic allocation boosts.
		let cap = rate::init_caps(lm, c);
		let mut dynalloc_logp = 6;
		total_bits <<= BITRES;
		let mut total_boost = 0;
		let mut tell = enc.tell_frac() as i32;
		for i in start..end {
			let width = (ci * rate::band_width(i)) << lm;
			// Six bits a boost, but no more than one bit and no less than an eighth per sample.
			let quanta = (width << BITRES).min((6 << BITRES).max(width));
			let mut loop_logp = dynalloc_logp;
			let mut boost = 0;
			let mut j = 0;
			while tell + (loop_logp << BITRES) < total_bits - total_boost && boost < cap[i] {
				let flag = j < offsets[i];
				enc.bit_logp(flag, loop_logp as u32);
				tell = enc.tell_frac() as i32;
				if !flag {
					break;
				}
				boost += quanta;
				total_boost += quanta;
				loop_logp = 1;
				j += 1;
			}
			// Make further boosts more likely.
			if j > 0 {
				dynalloc_logp = 2.max(dynalloc_logp - 1);
			}
			offsets[i] = boost;
		}

		let mut dual_stereo = false;
		if c == 2 {
			const INTENSITY_THRESHOLDS: [i32; BANDS] = [
				1, 2, 3, 4, 5, 6, 7, 8, 16, 24, 36, 44, 50, 56, 62, 67, 72, 79, 88, 106, 134,
			];
			const INTENSITY_HYSTERESIS: [i32; BANDS] = [1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 3, 3, 4, 5, 6, 8, 8];
			// 2.5 ms frames always use mid and side, short of a better analysis.
			if lm != 0 {
				dual_stereo = analysis::stereo_analysis(&x, lm, n);
			}
			self.intensity = analysis::hysteresis_decision(
				equiv_rate / 1000,
				&INTENSITY_THRESHOLDS,
				&INTENSITY_HYSTERESIS,
				self.intensity,
			);
			self.intensity = end.min(start.max(self.intensity));
		}

		let mut alloc_trim = 5;
		if tell + (6 << BITRES) <= total_bits - total_boost {
			if start > 0 {
				self.stereo_saving = 0.0;
			} else {
				alloc_trim = analysis::alloc_trim_analysis(
					&x,
					&band_log_e,
					end,
					lm,
					c,
					n,
					self.analysis.as_ref(),
					&mut self.stereo_saving,
					tf_estimate,
					self.intensity,
					equiv_rate,
				);
			}
			enc.icdf(alloc_trim as usize, &TRIM_ICDF, 7);
			tell = enc.tell_frac() as i32;
		}

		// Never shrink a VBR frame so much that the encoder runs out of bits; the two bytes
		// of margin keep the decoder's bust prevention from triggering so far.
		let mut min_allowed = ((tell + total_boost + (1 << (BITRES + 3)) - 1) >> (BITRES + 3)) + 2;
		// Leave hybrid frames the 37 bits a redundant frame's signalling needs, as a shorter
		// packet would desynchronize the range decoder.
		if hybrid {
			min_allowed =
				min_allowed.max((tell0_frac + (37 << BITRES) + total_boost + (1 << (BITRES + 3)) - 1) >> (BITRES + 3));
		}

		if vbr_rate > 0 {
			let lm_diff = (MAX_LM - lm) as i32;
			// Never more than 510 kb/s, even for short frames, as the allocator can't use it.
			nb_compressed_bytes = nb_compressed_bytes.min(MAX_FRAME_BYTES as i32 >> (3 - lm));
			let mut base_target = if hybrid {
				0.max(vbr_rate - ((9 * ci + 4) << BITRES))
			} else {
				vbr_rate - ((40 * ci + 20) << BITRES)
			};
			if self.constrained_vbr {
				base_target += self.vbr_offset >> lm_diff;
			}
			let mut target = if hybrid {
				let mut target = base_target;
				// Tonal frames (offset below 100) need more bits than noisy ones.
				if self.silk_info.offset < 100 {
					target += 12 << BITRES >> (3 - lm);
				}
				if self.silk_info.offset > 100 {
					target -= 18 << BITRES >> (3 - lm);
				}
				// Boost transients and vowels with large temporal spikes.
				target += ((tf_estimate - 0.25) * (50 << BITRES) as f32) as i32;
				// Give strong transients enough bits to fold the first two bands rather than
				// code noise.
				if tf_estimate > 0.7 {
					target = target.max(50 << BITRES);
				}
				target
			} else {
				analysis::compute_vbr(&analysis::Vbr {
					analysis: self.analysis.as_ref(),
					base_target,
					lm,
					bitrate: equiv_rate,
					last_coded_bands: self.last_coded_bands,
					channels: c,
					intensity: self.intensity,
					constrained_vbr: self.constrained_vbr,
					stereo_saving: self.stereo_saving,
					tot_boost: boosts.tot_boost,
					tf_estimate,
					pitch_change,
					max_depth: boosts.max_depth,
					temporal_vbr,
				})
			};
			// Add the space used so far.
			target += tell;
			nb_available_bytes = (target + (1 << (BITRES + 2))) >> (BITRES + 3);
			nb_available_bytes = min_allowed.max(nb_available_bytes);
			nb_available_bytes = nb_compressed_bytes.min(nb_available_bytes);
			// How far the frame missed its target.
			let mut delta = target - vbr_rate;
			target = nb_available_bytes << (BITRES + 3);
			// Silence doesn't adjust the drift, which would shoot the rate up after it, but it
			// lets the reservoir refill, undershooting the target on mostly silent input.
			if silence {
				nb_available_bytes = 2;
				target = (2 * 8) << BITRES;
				delta = 0;
			}
			let alpha = if self.vbr_count < 970 {
				self.vbr_count += 1;
				1.0 / (self.vbr_count + 20) as f32
			} else {
				0.001
			};
			// Bits used beyond the allowance.
			if self.constrained_vbr {
				self.vbr_reservoir += target - vbr_rate;
			}
			// The offset that reaches the target.
			if self.constrained_vbr {
				self.vbr_drift += (alpha * ((delta * (1 << lm_diff)) - self.vbr_offset - self.vbr_drift) as f32) as i32;
				self.vbr_offset = -self.vbr_drift;
			}
			if self.constrained_vbr && self.vbr_reservoir < 0 {
				// Under the minimum: raise the rate, unless coding silence.
				let adjust = -self.vbr_reservoir / (8 << BITRES);
				if !silence {
					nb_available_bytes += adjust;
				}
				self.vbr_reservoir = 0;
			}
			nb_compressed_bytes = nb_compressed_bytes.min(nb_available_bytes);
			// Move the raw bits to the new end.
			enc.shrink(nb_compressed_bytes as usize);
		}

		// Bit allocation: the packet, less where we are, less a bit of safety.
		let mut bits = ((nb_compressed_bytes * 8) << BITRES) - enc.tell_frac() as i32 - 1;
		let anti_collapse_rsv = if transient && lm >= 2 && bits >= (lm as i32 + 2) << BITRES {
			1 << BITRES
		} else {
			0
		};
		bits -= anti_collapse_rsv;
		let mut signal_bandwidth = end - 1;
		if let Some(analysis) = &self.analysis {
			let min_bandwidth = if equiv_rate < 32000 * ci {
				13
			} else if equiv_rate < 48000 * ci {
				16
			} else if equiv_rate < 60000 * ci {
				18
			} else if equiv_rate < 80000 * ci {
				19
			} else {
				20
			};
			signal_bandwidth = analysis.bandwidth.max(min_bandwidth);
		}
		let alloc = rate::compute_allocation(
			start,
			end,
			&offsets,
			&cap,
			alloc_trim,
			bits,
			c,
			lm,
			rate::Signal::Encode(
				&mut enc,
				rate::Choices {
					prev_coded_bands: self.last_coded_bands,
					signal_bandwidth,
					intensity: self.intensity,
					dual_stereo,
				},
			),
		);
		self.intensity = alloc.intensity;
		self.last_coded_bands = if self.last_coded_bands != 0 {
			(self.last_coded_bands + 1).min((self.last_coded_bands - 1).max(alloc.coded_bands))
		} else {
			alloc.coded_bands
		};

		energy::quant_fine(
			start,
			end,
			&mut self.old_band_e,
			&mut error,
			&alloc.fine_quant,
			&mut enc,
			c,
		);
		self.energy_error = [0.0; 2 * BANDS];

		// Residual quantization.
		let (x, y) = x[..c * n].split_at_mut(n);
		bands::quant_all_bands(
			&Coding {
				start,
				end,
				short_blocks,
				spread: self.spread_decision,
				tf_res: &tf_res,
				total_bits: nb_compressed_bytes * (8 << BITRES) - anti_collapse_rsv,
				lm,
				disable_inv: self.disable_inv,
			},
			&alloc,
			Channels {
				x,
				y: (c == 2).then_some(y),
			},
			bands::Direction::Encode {
				enc: &mut enc,
				band_e: &band_e,
				complexity: self.complexity,
			},
			&mut self.rng,
		);

		if anti_collapse_rsv > 0 {
			let anti_collapse_on = self.consec_transient < 2;
			enc.bits(u32::from(anti_collapse_on), 1);
		}
		energy::quant_finalise(
			start,
			end,
			&mut self.old_band_e,
			&mut error,
			&alloc.fine_quant,
			&alloc.fine_priority,
			nb_compressed_bytes * 8 - enc.tell() as i32,
			&mut enc,
			c,
		);
		for ch in 0..c {
			for i in start..end {
				let b = i + ch * BANDS;
				self.energy_error[b] = math::max(-0.5, math::min(0.5, error[b]));
			}
		}
		if silence {
			self.old_band_e[..c * BANDS].fill(-28.0);
		}
		self.prefilter = comb::Filter {
			period: pf.pitch,
			gain: pf.gain,
			tapset: prefilter_tapset,
		};
		if cc == 2 && c == 1 {
			self.old_band_e.copy_within(..BANDS, BANDS);
		}
		let used = cc * BANDS;
		if transient {
			for (log_e, &band_e) in self.old_log_e[..used].iter_mut().zip(&self.old_band_e) {
				*log_e = math::min(*log_e, band_e);
			}
		} else {
			self.old_log_e2[..used].copy_from_slice(&self.old_log_e[..used]);
			self.old_log_e[..used].copy_from_slice(&self.old_band_e[..used]);
		}
		// In case start or end were to change.
		for ch in 0..cc {
			for i in (0..start).chain(end..BANDS) {
				self.old_band_e[ch * BANDS + i] = 0.0;
				self.old_log_e[ch * BANDS + i] = -28.0;
				self.old_log_e2[ch * BANDS + i] = -28.0;
			}
		}
		if transient || transient_got_disabled {
			self.consec_transient += 1;
		} else {
			self.consec_transient = 0;
		}
		self.rng = enc.range();
		// Any room left, only at very high rates, is already zeros.
		enc.finish().map_err(|_| Error::Internal)
	}
}

/// The bits a frame of `frame_size` samples at 48 kHz gets at `bitrate`.
fn bitrate_to_bits(bitrate: i32, frame_size: usize) -> i32 {
	bitrate * 6 / (6 * 48000 / frame_size as i32)
}

/// The largest magnitude in `x`.
fn max_abs(x: &[f32]) -> f32 {
	let mut max = 0.0f32;
	let mut min = 0.0f32;
	for &x in x {
		max = math::max(max, x);
		min = math::min(min, x);
	}
	math::max(max, -min)
}

/// Pre-emphasize channel 0 of the `cc` interleaved channels of `pcm` into `out`, scaled to
/// CELT's signal range, inserting zeros to upsample and clipping when `clip`.
fn preemphasis(pcm: &[f32], out: &mut [f32], cc: usize, upsample: usize, mem: &mut f32, clip: bool) {
	let n = out.len();
	let mut m = *mem;
	let nu = n / upsample;
	if upsample != 1 {
		out.fill(0.0);
	}
	for i in 0..nu {
		out[i * upsample] = CELT_SIG_SCALE * pcm[cc * i];
	}
	if clip {
		// Clip to avoid encoding non-portable files.
		for i in 0..nu {
			out[i * upsample] = math::max(-65536.0, math::min(65536.0, out[i * upsample]));
		}
	}
	for x in out.iter_mut() {
		let sample = *x;
		*x = sample - m;
		m = PREEMPH * sample;
	}
	*mem = m;
}

/// Window and transform each of the `cc` channels of `input` into `freq`, as one long MDCT
/// or `2^lm` interleaved short ones, downmixing to `c` channels and scaling for upsampling.
fn compute_mdcts(
	short_blocks: bool,
	input: &[f32],
	freq: &mut [f32; 2 * MAX_FRAME],
	c: usize,
	cc: usize,
	lm: usize,
	upsample: usize,
) {
	let (blocks, n, shift) = if short_blocks {
		(1 << lm, SHORT_MDCT_SIZE, MAX_LM)
	} else {
		(1, SHORT_MDCT_SIZE << lm, MAX_LM - lm)
	};
	let frame = blocks * n;
	let mut scratch: mdct::Scratch = [Default::default(); MAX_FRAME / 2];
	for ch in 0..cc {
		for b in 0..blocks {
			mdct::forward(
				&input[ch * (frame + OVERLAP) + b * n..],
				&mut freq[b + ch * frame..],
				shift,
				blocks,
				&mut scratch,
			);
		}
	}
	if cc == 2 && c == 1 {
		for i in 0..frame {
			freq[i] = 0.5 * freq[i] + 0.5 * freq[frame + i];
		}
	}
	if upsample != 1 {
		for ch in 0..c {
			let bound = frame / upsample;
			let channel = &mut freq[ch * frame..(ch + 1) * frame];
			for f in &mut channel[..bound] {
				*f *= upsample as f32;
			}
			channel[bound..].fill(0.0);
		}
	}
}

/// Code each band's time-frequency resolution change in `tf_res`, as changes from the last
/// band, then map them through the selected table.
fn tf_encode(
	start: usize,
	end: usize,
	transient: bool,
	tf_res: &mut [i32; BANDS],
	lm: usize,
	tf_select: usize,
	enc: &mut range::Encoder,
) {
	let mut budget = enc.len() as u32 * 8;
	let mut tell = enc.tell();
	let mut logp = if transient { 2 } else { 4 };
	// Reserve space for the selector.
	let tf_select_rsv = lm > 0 && tell + logp < budget;
	budget -= u32::from(tf_select_rsv);
	let mut curr = 0;
	let mut tf_changed = 0;
	for tf in &mut tf_res[start..end] {
		if tell + logp <= budget {
			enc.bit_logp(*tf ^ curr != 0, logp);
			tell = enc.tell();
			curr = *tf;
			tf_changed |= curr;
		} else {
			*tf = curr;
		}
		logp = if transient { 4 } else { 5 };
	}
	let row = &TF_SELECT_TABLE[lm];
	let t = 4 * usize::from(transient);
	let changed = tf_changed as usize;
	// Code the selector only where it makes a difference.
	let tf_select = if tf_select_rsv && row[t + changed] != row[t + 2 + changed] {
		enc.bit_logp(tf_select != 0, 1);
		tf_select
	} else {
		0
	};
	for tf in &mut tf_res[start..end] {
		*tf = i32::from(row[t + 2 * tf_select + *tf as usize]);
	}
}
