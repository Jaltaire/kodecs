//! The pitch prefilter, a comb filter the decoder's postfilter undoes, from libopus's
//! celt/celt_encoder.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2010 Xiph.Org Foundation, and 2008 Gregory Maxwell.

use std::f64::consts::PI;

use super::super::comb::{Filter, comb_filter};
use super::super::math;
use super::super::pitch;
use super::super::tables::WINDOW;
use super::super::{COMBFILTER_MINPERIOD, MAX_FRAME, MAX_PERIOD, OVERLAP};
use super::Encoder;

// The filter history must hold a whole frame.
const _: () = assert!(MAX_FRAME < MAX_PERIOD);

/// What the prefilter decided for a frame.
pub(super) struct Prefilter {
	/// The comb filter's period, coded when `on`.
	pub pitch: usize,
	/// The comb filter's gain, zero when off.
	pub gain: f32,
	/// The coded gain, `gain / 0.09375 - 1`.
	pub qg: i32,
	pub on: bool,
}

/// How the prefilter runs on a frame.
pub(super) struct Settings {
	pub tapset: usize,
	/// Whether the frame has the bits and signal for a prefilter at all.
	pub enabled: bool,
	pub tf_estimate: f32,
	pub available_bytes: i32,
	pub tone_freq: f32,
	pub toneishness: f32,
}

impl Encoder {
	/// Find the pitch period and gain of the `n` new samples after the overlap in each of
	/// the `cc` runs of `n + OVERLAP` samples in `input`, and apply the prefilter to them in
	/// place, keeping it only when it helps.
	pub(super) fn run_prefilter(&mut self, input: &mut [f32], cc: usize, n: usize, settings: &Settings) -> Prefilter {
		let &Settings {
			tapset,
			enabled,
			tf_estimate,
			available_bytes,
			mut tone_freq,
			toneishness,
		} = settings;
		let stride = n + OVERLAP;
		// Each channel's filter history, then the frame.
		let mut pre = [[0.0f32; MAX_PERIOD + MAX_FRAME]; 2];
		for c in 0..cc {
			pre[c][..MAX_PERIOD].copy_from_slice(&self.prefilter_mem[c]);
			pre[c][MAX_PERIOD..MAX_PERIOD + n].copy_from_slice(&input[c * stride + OVERLAP..c * stride + stride]);
		}

		let pitch_index;
		let mut gain1;
		if enabled && toneishness > 0.99 {
			// The pitch estimator is unreliable on a single tone, so filter at the tone itself.
			// Above 24 kHz, use the postfilter's alias; the threshold is just above pi to spare
			// 48 kHz.
			#[expect(clippy::approx_constant, reason = "libopus's literals, which round differently")]
			if tone_freq >= 3.1416 {
				tone_freq = 3.141593 - tone_freq;
			}
			// Double the pitch until the postfilter can take it.
			let mut multiple = 1;
			while tone_freq >= multiple as f32 * 0.39 {
				multiple += 1;
			}
			pitch_index = if tone_freq > 0.006148 {
				let period = (0.5 + 2.0 * PI * f64::from(multiple) / f64::from(tone_freq)).floor() as usize;
				period.min(MAX_PERIOD - 2)
			} else {
				// A very low tone fares better with the filter's DC response at the shortest
				// period.
				COMBFILTER_MINPERIOD
			};
			gain1 = 0.75;
		} else if enabled && self.complexity >= 5 {
			let mut pitch_buf = [0.0f32; (MAX_PERIOD + MAX_FRAME) >> 1];
			let pitch_buf = &mut pitch_buf[..(MAX_PERIOD + n) >> 1];
			let channels = [&pre[0][..MAX_PERIOD + n], &pre[1][..MAX_PERIOD + n]];
			pitch::pitch_downsample(&channels[..cc], pitch_buf);
			// Skip the last 1.5 octaves of the range, where short-term correlation gives too
			// many false positives.
			let found = pitch::pitch_search(
				&pitch_buf[MAX_PERIOD >> 1..],
				pitch_buf,
				n,
				MAX_PERIOD - 3 * COMBFILTER_MINPERIOD,
			);
			let (period, gain) = pitch::remove_doubling(
				pitch_buf,
				MAX_PERIOD,
				COMBFILTER_MINPERIOD,
				n,
				MAX_PERIOD - found,
				self.prefilter.period,
				self.prefilter.gain,
			);
			pitch_index = period.min(MAX_PERIOD - 2);
			gain1 = 0.7 * gain;
			if self.loss_rate > 2 {
				gain1 *= 0.5;
			}
			if self.loss_rate > 4 {
				gain1 *= 0.5;
			}
			if self.loss_rate > 8 {
				gain1 = 0.0;
			}
		} else {
			gain1 = 0.0;
			pitch_index = COMBFILTER_MINPERIOD;
		}
		if let Some(analysis) = &self.analysis {
			gain1 *= analysis.max_pitch_ratio;
		}

		// The gain threshold, adjusted for rate and continuity.
		let mut pf_threshold = 0.2f32;
		if (pitch_index as i32 - self.prefilter.period as i32).abs() * 10 > pitch_index as i32 {
			pf_threshold += 0.2;
			// Strong transients without continuity get no prefilter at all.
			if tf_estimate > 0.98 {
				gain1 = 0.0;
			}
		}
		if available_bytes < 25 {
			pf_threshold += 0.1;
		}
		if available_bytes < 35 {
			pf_threshold += 0.1;
		}
		if self.prefilter.gain > 0.4 {
			pf_threshold -= 0.1;
		}
		if self.prefilter.gain > 0.55 {
			pf_threshold -= 0.1;
		}
		pf_threshold = math::max(pf_threshold, 0.2);
		let mut qg;
		let mut on;
		if gain1 < pf_threshold {
			gain1 = 0.0;
			on = false;
			qg = 0;
		} else {
			if (gain1 - self.prefilter.gain).abs() < 0.1 {
				gain1 = self.prefilter.gain;
			}
			qg = (math::floor_int(0.5 + gain1 * 32.0 / 3.0) - 1).clamp(0, 7);
			gain1 = 0.09375 * (qg + 1) as f32;
			on = true;
		}

		// libopus also filters the first `SHORT_MDCT_SIZE - OVERLAP` samples with the old
		// filter alone; the standard mode has none.
		self.prefilter.period = self.prefilter.period.max(COMBFILTER_MINPERIOD);
		let old = Filter {
			gain: -self.prefilter.gain,
			..self.prefilter
		};
		let new = Filter {
			period: pitch_index,
			gain: -gain1,
			tapset,
		};
		let mut before = [0.0f32; 2];
		let mut after = [0.0f32; 2];
		for c in 0..cc {
			let channel = &mut input[c * stride..(c + 1) * stride];
			channel[..OVERLAP].copy_from_slice(&self.in_mem[c]);
			for &x in &channel[OVERLAP..] {
				before[c] += x.abs();
			}
			comb_filter(
				&mut pre[c],
				MAX_PERIOD,
				Some(&mut channel[OVERLAP..]),
				n,
				old,
				new,
				Some(&WINDOW),
			);
			for &x in &channel[OVERLAP..] {
				after[c] += x.abs();
			}
		}

		let cancel = if cc == 2 {
			let thresh = [
				0.25 * gain1 * before[0] + 0.01 * before[1],
				0.25 * gain1 * before[1] + 0.01 * before[0],
			];
			// Don't filter if one channel gets significantly worse, or neither gets
			// significantly better.
			after[0] - before[0] > thresh[0]
				|| after[1] - before[1] > thresh[1]
				|| (before[0] - after[0] < thresh[0] && before[1] - after[1] < thresh[1])
		} else {
			after[0] > before[0]
		};
		if cancel {
			// Fade the old filter out over the overlap instead.
			let new = Filter { gain: 0.0, ..new };
			for c in 0..cc {
				let channel = &mut input[c * stride + OVERLAP..(c + 1) * stride];
				channel.copy_from_slice(&pre[c][MAX_PERIOD..MAX_PERIOD + n]);
				comb_filter(
					&mut pre[c],
					MAX_PERIOD,
					Some(&mut channel[..OVERLAP]),
					OVERLAP,
					old,
					new,
					Some(&WINDOW),
				);
			}
			gain1 = 0.0;
			on = false;
			qg = 0;
		}

		for c in 0..cc {
			self.in_mem[c].copy_from_slice(&input[c * stride + n..(c + 1) * stride]);
			let mem = &mut self.prefilter_mem[c];
			mem.copy_within(n.., 0);
			mem[MAX_PERIOD - n..].copy_from_slice(&pre[c][MAX_PERIOD..MAX_PERIOD + n]);
		}
		Prefilter {
			pitch: pitch_index,
			gain: gain1,
			qg,
			on,
		}
	}
}
