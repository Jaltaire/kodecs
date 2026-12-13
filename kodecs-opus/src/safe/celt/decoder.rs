//! The CELT frame decoder and its packet loss concealment, from libopus's
//! celt/celt_decoder.c and celt/celt.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2010 Xiph.Org Foundation, and 2008 Gregory Maxwell.

use super::bands::{self, Channels, Coding};
use super::comb::{self, comb_filter};
use super::energy;
use super::lpc;
use super::math;
use super::mdct;
use super::pitch;
use super::rate;
use super::tables::{EBANDS, PREEMPH, SPREAD_ICDF, TAPSET_ICDF, TF_SELECT_TABLE, TRIM_ICDF, WINDOW};
use super::vq;
use super::{
	BANDS, COMBFILTER_MINPERIOD, DECODE_BUFFER_SIZE, LPC_ORDER, MAX_FRAME, MAX_FRAME_BYTES, MAX_LM, MAX_PERIOD,
	OVERLAP, SHORT_MDCT_SIZE, SPREAD_NORMAL,
};
use crate::safe::Error;
use crate::safe::config::SampleRate;
use crate::safe::math::CELT_SIG_SCALE;
use crate::safe::range::{self, BIT_RESOLUTION};

const BITRES: i32 = BIT_RESOLUTION as i32;
/// The longest pitch lag concealment searches, a 66.67 Hz pitch.
const PLC_PITCH_LAG_MAX: usize = 720;
/// The shortest pitch lag concealment searches, a 480 Hz pitch.
const PLC_PITCH_LAG_MIN: usize = 100;
/// The samples each channel's history holds.
const BUFFER: usize = DECODE_BUFFER_SIZE + OVERLAP;

/// How the last frame was produced, which decides how the next loss conceals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameType {
	None,
	Normal,
	PlcNoise,
	PlcPeriodic,
}

/// A CELT decoder for one or two channels in the standard 48 kHz mode.
pub(crate) struct Decoder {
	channels: usize,
	stream_channels: usize,
	downsample: usize,
	start: usize,
	end: usize,
	disable_inv: bool,

	// Everything below is cleared by a reset.
	rng: u32,
	last_pitch_index: usize,
	loss_duration: i32,
	plc_duration: i32,
	last_frame_type: FrameType,
	skip_plc: bool,
	postfilter: comb::Filter,
	postfilter_old: comb::Filter,
	prefilter_and_fold: bool,
	preemph_mem: [f32; 2],
	/// Each channel's output history, then the MDCT overlap.
	decode_mem: [[f32; BUFFER]; 2],
	old_band_e: [f32; 2 * BANDS],
	old_log_e: [f32; 2 * BANDS],
	old_log_e2: [f32; 2 * BANDS],
	background_log_e: [f32; 2 * BANDS],
	lpc: [[f32; LPC_ORDER]; 2],
	/// The inverse MDCT's FFT buffer, which holds nothing between calls.
	mdct_scratch: mdct::Scratch,
	/// The frame's normalized spectrum, channel after channel; holds nothing between calls,
	/// and each frame writes the bins of the bands synthesis reads.
	spectrum: [f32; 2 * MAX_FRAME],
	/// Synthesis's denormalized spectra, which `bands::denormalise` writes whole up to the
	/// frame size before the IMDCT reads them; hold nothing between calls.
	freq: [[f32; MAX_FRAME]; 2],
}

/// What a frame decode reads.
pub(crate) enum Frame<'d, 'a> {
	/// The frame was lost: conceal it.
	Lost,
	/// Decode the frame from the range decoder, positioned at its CELT layer.
	Coded(&'d mut range::Decoder<'a>),
}

impl Decoder {
	/// A decoder of `channels` channels at `rate`.
	pub(crate) fn new(rate: SampleRate, channels: usize) -> Result<Self, Error> {
		if !(1..=2).contains(&channels) {
			return Err(Error::BadArg);
		}
		let downsample = match rate {
			SampleRate::Hz48000 => 1,
			SampleRate::Hz24000 => 2,
			SampleRate::Hz16000 => 3,
			SampleRate::Hz12000 => 4,
			SampleRate::Hz8000 => 6,
		};
		let mut decoder = Self {
			channels,
			stream_channels: channels,
			downsample,
			start: 0,
			end: BANDS,
			disable_inv: channels == 1,
			rng: 0,
			last_pitch_index: 0,
			loss_duration: 0,
			plc_duration: 0,
			last_frame_type: FrameType::None,
			skip_plc: true,
			postfilter: comb::Filter::default(),
			postfilter_old: comb::Filter::default(),
			prefilter_and_fold: false,
			preemph_mem: [0.0; 2],
			decode_mem: [[0.0; BUFFER]; 2],
			old_band_e: [0.0; 2 * BANDS],
			old_log_e: [0.0; 2 * BANDS],
			old_log_e2: [0.0; 2 * BANDS],
			background_log_e: [0.0; 2 * BANDS],
			lpc: [[0.0; LPC_ORDER]; 2],
			mdct_scratch: [Default::default(); _],
			spectrum: [0.0; 2 * MAX_FRAME],
			freq: [[0.0; MAX_FRAME]; 2],
		};
		decoder.reset();
		Ok(decoder)
	}

	/// The range coder's state after the last frame, as `OPUS_GET_FINAL_RANGE` reports it.
	pub(crate) fn final_range(&self) -> u32 {
		self.rng
	}

	/// Forget all history.
	pub(crate) fn reset(&mut self) {
		self.rng = 0;
		self.last_pitch_index = 0;
		self.loss_duration = 0;
		self.plc_duration = 0;
		self.last_frame_type = FrameType::None;
		self.skip_plc = true;
		self.postfilter = comb::Filter::default();
		self.postfilter_old = comb::Filter::default();
		self.prefilter_and_fold = false;
		self.preemph_mem = [0.0; 2];
		self.decode_mem = [[0.0; BUFFER]; 2];
		self.old_band_e = [0.0; 2 * BANDS];
		self.old_log_e = [-28.0; 2 * BANDS];
		self.old_log_e2 = [-28.0; 2 * BANDS];
		self.background_log_e = [0.0; 2 * BANDS];
		self.lpc = [[0.0; LPC_ORDER]; 2];
	}

	/// Decode bands from `start` on, as hybrid frames start above SILK's.
	pub(crate) fn set_start_band(&mut self, start: usize) {
		assert!(start < BANDS, "start band {start} out of range");
		self.start = start;
	}

	/// Decode bands below `end`, as the packet's bandwidth limits.
	pub(crate) fn set_end_band(&mut self, end: usize) {
		assert!((1..=BANDS).contains(&end), "end band {end} out of range");
		self.end = end;
	}

	/// The channels coded in the stream, which can differ from those output.
	pub(crate) fn set_stream_channels(&mut self, channels: usize) {
		assert!((1..=2).contains(&channels), "{channels} stream channels");
		self.stream_channels = channels;
	}

	/// Decode or conceal `frame_size` samples per channel at the output rate into
	/// interleaved `pcm`, adding to it when `accum`, and return the samples per channel.
	pub(crate) fn decode(
		&mut self,
		frame: Frame,
		pcm: &mut [f32],
		frame_size: usize,
		accum: bool,
	) -> Result<usize, Error> {
		let frame_size = frame_size * self.downsample;
		let lm = (0..=MAX_LM)
			.find(|&lm| SHORT_MDCT_SIZE << lm == frame_size)
			.ok_or(Error::BadArg)?;
		let n = SHORT_MDCT_SIZE << lm;
		if pcm.len() < n / self.downsample * self.channels {
			return Err(Error::BufferTooSmall);
		}
		let dec = match frame {
			Frame::Coded(dec) if dec.len() > MAX_FRAME_BYTES => return Err(Error::BadArg),
			Frame::Coded(dec) if dec.len() > 1 => dec,
			_ => {
				self.decode_lost(n, lm);
				self.deemphasis(pcm, n, accum);
				return Ok(frame_size / self.downsample);
			}
		};
		self.decode_frame(dec, n, lm);
		self.deemphasis(pcm, n, accum);
		self.loss_duration = 0;
		self.plc_duration = 0;
		self.last_frame_type = FrameType::Normal;
		self.prefilter_and_fold = false;
		if dec.tell() > 8 * dec.len() as u32 {
			return Err(Error::Internal);
		}
		Ok(frame_size / self.downsample)
	}

	/// Decode one coded frame of `n` samples at 48 kHz into the history.
	fn decode_frame(&mut self, dec: &mut range::Decoder, n: usize, lm: usize) {
		let cc = self.channels;
		let c = self.stream_channels;
		let start = self.start;
		let end = self.end;
		let eff_end = end.min(BANDS);
		let m = 1 << lm;
		let len = dec.len() as i32;

		// Two packets in a row must arrive before concealment turns periodic.
		if self.loss_duration == 0 {
			self.skip_plc = false;
		}

		if c == 1 {
			for i in 0..BANDS {
				self.old_band_e[i] = math::max(self.old_band_e[i], self.old_band_e[BANDS + i]);
			}
		}

		let mut total_bits = len * 8;
		let mut tell = dec.tell() as i32;
		let silence = if tell >= total_bits {
			true
		} else if tell == 1 {
			dec.bit_logp(15)
		} else {
			false
		};
		if silence {
			// Pretend all the remaining bits were read.
			tell = len * 8;
			dec.skip_to_end();
		}

		let mut postfilter = comb::Filter::default();
		if start == 0 && tell + 16 <= total_bits {
			if dec.bit_logp(1) {
				let octave = dec.uint(6);
				postfilter.period = ((16 << octave) + dec.bits(4 + octave) - 1) as usize;
				let qg = dec.bits(3);
				if dec.tell() as i32 + 2 <= total_bits {
					postfilter.tapset = dec.icdf(&TAPSET_ICDF, 2);
				}
				postfilter.gain = 0.09375 * (qg + 1) as f32;
			}
			tell = dec.tell() as i32;
		}

		let transient = if lm > 0 && tell + 3 <= total_bits {
			let transient = dec.bit_logp(3);
			tell = dec.tell() as i32;
			transient
		} else {
			false
		};

		let intra = tell + 3 <= total_bits && dec.bit_logp(3);
		// Recovering from a loss, keep the energy prediction safe from loud artifacts.
		if !intra && self.loss_duration != 0 {
			self.limit_energy_after_loss(lm);
		}
		energy::unquant_coarse(start, end, &mut self.old_band_e, intra, dec, c, lm);

		let tf_res = tf_decode(start, end, transient, lm, dec);

		let tell = dec.tell() as i32;
		let spread = if tell + 4 <= total_bits {
			dec.icdf(&SPREAD_ICDF, 5)
		} else {
			SPREAD_NORMAL
		};

		let cap = rate::init_caps(lm, c);
		let mut offsets = [0; BANDS];
		let mut dynalloc_logp = 6;
		total_bits <<= BITRES;
		let mut tell = dec.tell_frac() as i32;
		for i in start..end {
			let width = (c as i32 * rate::band_width(i)) << lm;
			// Six bits a boost, but no more than one bit and no less than an eighth per sample.
			let quanta = (width << BITRES).min((6 << BITRES).max(width));
			let mut loop_logp = dynalloc_logp;
			let mut boost = 0;
			while tell + (loop_logp << BITRES) < total_bits && boost < cap[i] {
				let flag = dec.bit_logp(loop_logp as u32);
				tell = dec.tell_frac() as i32;
				if !flag {
					break;
				}
				boost += quanta;
				total_bits -= quanta;
				loop_logp = 1;
			}
			offsets[i] = boost;
			// Make further boosts more likely.
			if boost > 0 {
				dynalloc_logp = 2.max(dynalloc_logp - 1);
			}
		}

		let alloc_trim = if tell + (6 << BITRES) <= total_bits {
			dec.icdf(&TRIM_ICDF, 7) as i32
		} else {
			5
		};

		let mut bits = ((len * 8) << BITRES) - dec.tell_frac() as i32 - 1;
		let anti_collapse_rsv = if transient && lm >= 2 && bits >= (lm as i32 + 2) << BITRES {
			1 << BITRES
		} else {
			0
		};
		bits -= anti_collapse_rsv;

		let alloc = rate::compute_allocation(
			start,
			end,
			&offsets,
			&cap,
			alloc_trim,
			bits,
			c,
			lm,
			rate::Signal::Decode(dec),
		);
		energy::unquant_fine(start, end, &mut self.old_band_e, &alloc.fine_quant, dec, c);

		for mem in &mut self.decode_mem[..cc] {
			mem.copy_within(n.., 0);
		}

		// Decode the fixed codebook.
		let spectrum = poisoned(&mut self.spectrum);
		let (x, y) = spectrum[..c * n].split_at_mut(n);
		let coding = Coding {
			start,
			end,
			short_blocks: transient,
			spread,
			tf_res: &tf_res,
			total_bits: len * (8 << BITRES) - anti_collapse_rsv,
			lm,
			disable_inv: self.disable_inv,
		};
		let channels = Channels {
			x,
			y: (c == 2).then_some(y),
		};
		let collapse_masks =
			bands::quant_all_bands(&coding, &alloc, channels, bands::Direction::Decode(dec), &mut self.rng);

		let anti_collapse_on = anti_collapse_rsv > 0 && dec.bits(1) != 0;
		let bits_left = len * 8 - dec.tell() as i32;
		energy::unquant_finalise(
			start,
			end,
			&mut self.old_band_e,
			&alloc.fine_quant,
			&alloc.fine_priority,
			bits_left,
			dec,
			c,
		);
		if anti_collapse_on {
			bands::anti_collapse(
				&mut self.spectrum,
				&collapse_masks,
				lm,
				c,
				n,
				start..end,
				&self.old_band_e,
				&self.old_log_e,
				&self.old_log_e2,
				&alloc.pulses,
				self.rng,
			);
		}

		if silence {
			self.old_band_e[..c * BANDS].fill(-28.0);
		}
		if self.prefilter_and_fold {
			self.prefilter_and_fold(n);
		}
		self.synthesis(start, eff_end, c, transient, lm, silence, n);

		self.postfilter_frame(n, lm, postfilter);

		if c == 1 {
			self.old_band_e.copy_within(..BANDS, BANDS);
		}
		if transient {
			for (log_e, &band_e) in self.old_log_e.iter_mut().zip(&self.old_band_e) {
				*log_e = math::min(*log_e, band_e);
			}
		} else {
			self.old_log_e2 = self.old_log_e;
			self.old_log_e = self.old_band_e;
		}
		// The noise floor normally rises at most 2.4 dB a second, but after a gap (as in DTX)
		// the update packet gets the weight of every missing one.
		let max_background_increase = 160.min(self.loss_duration + m) as f32 * 0.001;
		for (background, &band_e) in self.background_log_e.iter_mut().zip(&self.old_band_e) {
			*background = math::min(*background + max_background_increase, band_e);
		}
		// In case start or end were to change.
		for ch in 0..2 {
			for i in (0..start).chain(end..BANDS) {
				self.old_band_e[ch * BANDS + i] = 0.0;
				self.old_log_e[ch * BANDS + i] = -28.0;
				self.old_log_e2[ch * BANDS + i] = -28.0;
			}
		}
		self.rng = dec.range();
	}

	/// Pull the predicted energy down after a loss, continuing a decaying trend.
	fn limit_energy_after_loss(&mut self, lm: usize) {
		let missing = 10.min(self.loss_duration >> lm);
		let safety = match lm {
			0 => 1.5,
			1 => 0.5,
			_ => 0.0,
		};
		for c in 0..2 {
			for i in self.start..self.end {
				let k = c * BANDS + i;
				let e0 = self.old_band_e[k];
				let e1 = self.old_log_e[k];
				let e2 = self.old_log_e2[k];
				if e0 < math::max(e1, e2) {
					// Energy is already falling; continue the trend.
					let slope = math::min(math::max(e1 - e0, 0.5 * (e2 - e0)), 2.0);
					let e0 = e0 - math::max(0.0, (1 + missing) as f32 * slope);
					self.old_band_e[k] = math::max(-20.0, e0);
				} else {
					// Otherwise take the least of the last frames.
					self.old_band_e[k] = math::min(math::min(e0, e1), e2);
				}
				// Shorter frames fluctuate more naturally, so play it safe.
				self.old_band_e[k] -= safety;
			}
		}
	}

	/// Inverse-transform the first `n` bins of `self.spectrum`'s `c` coded channels into the
	/// history's last `n` samples of every output channel.
	#[expect(
		clippy::too_many_arguments,
		reason = "mirrors libopus's celt_synthesis, shared by decoding and concealment"
	)]
	fn synthesis(
		&mut self,
		start: usize,
		eff_end: usize,
		c: usize,
		transient: bool,
		lm: usize,
		silence: bool,
		n: usize,
	) {
		let cc = self.channels;
		let m = 1 << lm;
		let (blocks, nb, shift) = if transient {
			(m, SHORT_MDCT_SIZE, MAX_LM)
		} else {
			(1, SHORT_MDCT_SIZE << lm, MAX_LM - lm)
		};
		let out_start = DECODE_BUFFER_SIZE - n;
		let downsample = self.downsample;
		let denormalise = |x: &[f32], freq: &mut [f32], log_e: &[f32]| {
			bands::denormalise(x, freq, log_e, start, eff_end, m, downsample, silence);
		};
		let Self {
			spectrum,
			freq: [freq, freq2],
			mdct_scratch: scratch,
			decode_mem,
			old_band_e,
			..
		} = self;
		let mut imdct = |freq: &[f32], out: &mut [f32; BUFFER]| {
			for b in 0..blocks {
				mdct::backward(&freq[b..], blocks, &mut out[out_start + nb * b..], shift, scratch);
			}
		};
		let freq = &mut poisoned(freq)[..n];
		let freq2 = &mut poisoned(freq2)[..n];
		if cc == 2 && c == 1 {
			// A mono stream copied to both channels; each IMDCT destroys its input.
			denormalise(&spectrum[..n], freq, old_band_e);
			freq2.copy_from_slice(freq);
			imdct(freq2, &mut decode_mem[0]);
			imdct(freq, &mut decode_mem[1]);
		} else if cc == 1 && c == 2 {
			// A stereo stream downmixed to mono.
			denormalise(&spectrum[..n], freq, old_band_e);
			denormalise(&spectrum[n..2 * n], freq2, &old_band_e[BANDS..]);
			for (f, &f2) in freq.iter_mut().zip(freq2.iter()) {
				*f = 0.5 * *f + 0.5 * f2;
			}
			imdct(freq, &mut decode_mem[0]);
		} else {
			for ch in 0..cc {
				denormalise(&spectrum[ch * n..(ch + 1) * n], freq, &old_band_e[ch * BANDS..]);
				imdct(freq, &mut decode_mem[ch]);
			}
		}
	}

	/// Run the pitch postfilter over the frame's `n` new samples, cross-fading from the old
	/// parameters to the current ones in the first block and to `next` in the rest.
	fn postfilter_frame(&mut self, n: usize, lm: usize, next: comb::Filter) {
		let out_start = DECODE_BUFFER_SIZE - n;
		self.postfilter.period = self.postfilter.period.max(COMBFILTER_MINPERIOD);
		self.postfilter_old.period = self.postfilter_old.period.max(COMBFILTER_MINPERIOD);
		for mem in &mut self.decode_mem[..self.channels] {
			comb_filter(
				mem,
				out_start,
				None,
				SHORT_MDCT_SIZE,
				self.postfilter_old,
				self.postfilter,
				Some(&WINDOW),
			);
			if lm != 0 {
				comb_filter(
					mem,
					out_start + SHORT_MDCT_SIZE,
					None,
					n - SHORT_MDCT_SIZE,
					self.postfilter,
					next,
					Some(&WINDOW),
				);
			}
		}
		self.postfilter_old = self.postfilter;
		self.postfilter = next;
		if lm != 0 {
			self.postfilter_old = self.postfilter;
		}
	}

	/// Apply the postfilter to the overlap the next frame folds into, since the decoder
	/// re-applies it after the MDCT overlap, and simulate TDAC on the concealed audio so it
	/// blends with the next frame's MDCT.
	fn prefilter_and_fold(&mut self, n: usize) {
		let old = comb::Filter {
			gain: -self.postfilter_old.gain,
			..self.postfilter_old
		};
		let new = comb::Filter {
			gain: -self.postfilter.gain,
			..self.postfilter
		};
		for mem in &mut self.decode_mem[..self.channels] {
			let mut etmp = [0.0f32; OVERLAP];
			let at = DECODE_BUFFER_SIZE - n;
			comb_filter(mem, at, Some(&mut etmp), OVERLAP, old, new, None);
			for i in 0..OVERLAP / 2 {
				mem[at + i] = WINDOW[i] * etmp[OVERLAP - 1 - i] + WINDOW[OVERLAP - i - 1] * etmp[i];
			}
		}
	}

	/// Conceal a lost frame of `n` samples at 48 kHz: with noise at the last energies for long
	/// or repeated losses, otherwise by extending the last pitch period through an LPC filter.
	fn decode_lost(&mut self, n: usize, lm: usize) {
		let c = self.channels;
		let start = self.start;
		let periodic = !(self.plc_duration >= 40 || start != 0 || self.skip_plc);
		let curr_frame_type = if periodic {
			FrameType::PlcPeriodic
		} else {
			FrameType::PlcNoise
		};

		if periodic {
			self.conceal_periodic(n);
			self.prefilter_and_fold = true;
		} else {
			let end = self.end;
			let eff_end = start.max(end.min(BANDS));
			for mem in &mut self.decode_mem[..c] {
				mem.copy_within(n.., 0);
			}
			if self.prefilter_and_fold {
				self.prefilter_and_fold(n);
			}
			// Decay the energy.
			let decay = if self.loss_duration == 0 { 1.5 } else { 0.5 };
			for ch in 0..c {
				for i in start..end {
					let k = ch * BANDS + i;
					self.old_band_e[k] = math::max(self.background_log_e[k], self.old_band_e[k] - decay);
				}
			}
			let spectrum = poisoned(&mut self.spectrum);
			let mut seed = self.rng;
			for ch in 0..c {
				for i in start..eff_end {
					let bins = n * ch + ((EBANDS[i] as usize) << lm)..n * ch + ((EBANDS[i + 1] as usize) << lm);
					let band = &mut spectrum[bins];
					for x in band.iter_mut() {
						seed = math::lcg_rand(seed);
						*x = math::lcg_sample(seed);
					}
					vq::renormalise(band, 1.0);
				}
			}
			self.rng = seed;
			self.synthesis(start, eff_end, c, false, lm, false, n);
			// Run the postfilter with the last parameters.
			let last = self.postfilter;
			self.postfilter_frame(n, lm, last);
			self.prefilter_and_fold = false;
			// Skip periodic concealment until two packets arrive in a row.
			self.skip_plc = true;
		}

		// Saturate to avoid wrap-around.
		self.loss_duration = 10000.min(self.loss_duration + (1 << lm));
		self.plc_duration = 10000.min(self.plc_duration + (1 << lm));
		self.last_frame_type = curr_frame_type;
	}

	/// Extend the excitation of the last pitch period, decaying, through each channel's LPC
	/// synthesis filter.
	#[expect(
		clippy::neg_cmp_op_on_partial_ord,
		reason = "a negated comparison also catches NaN, as libopus's does"
	)]
	fn conceal_periodic(&mut self, n: usize) {
		let c = self.channels;
		let mut fade = 1.0f32;
		let new_pitch = self.last_frame_type != FrameType::PlcPeriodic;
		let pitch_index = if new_pitch {
			self.last_pitch_index = self.plc_pitch_search();
			self.last_pitch_index
		} else {
			fade = 0.8;
			self.last_pitch_index
		};

		// The excitation of two pitch periods, to detect a decaying signal, but no more than
		// MAX_PERIOD.
		let exc_length = (2 * pitch_index).min(MAX_PERIOD);
		for ch in 0..c {
			let buf = &mut self.decode_mem[ch];
			// The excitation, after LPC_ORDER samples of history.
			let mut exc = [0.0f32; MAX_PERIOD + LPC_ORDER];
			exc.copy_from_slice(&buf[DECODE_BUFFER_SIZE - MAX_PERIOD - LPC_ORDER..DECODE_BUFFER_SIZE]);

			if new_pitch {
				// LPC of the last MAX_PERIOD samples before the first loss, to work in the
				// excitation domain.
				let mut ac = [0.0f32; LPC_ORDER + 1];
				lpc::autocorr(&exc[LPC_ORDER..], &mut ac, Some(&WINDOW));
				// A noise floor of -40 dB.
				ac[0] *= 1.0001;
				// Lag windowing stabilizes the Levinson-Durbin recursion.
				for (i, ac) in ac.iter_mut().enumerate().skip(1) {
					*ac -= *ac * (0.008f32 * 0.008f32) * i as f32 * i as f32;
				}
				lpc::lpc(&mut self.lpc[ch], &ac);
			}
			let lpc = self.lpc[ch];
			// The excitation of the exc_length samples before the loss; the FIR filter can't run
			// in place.
			let mut fir_tmp = [0.0f32; MAX_PERIOD];
			let fir_tmp = &mut fir_tmp[..exc_length];
			lpc::fir(&exc[MAX_PERIOD - exc_length..], &lpc, fir_tmp);
			exc[LPC_ORDER + MAX_PERIOD - exc_length..].copy_from_slice(fir_tmp);
			let exc = &exc[LPC_ORDER..];

			// How fast the waveform decays, so concealment never adds energy to a decaying
			// segment.
			let decay = {
				let (mut e1, mut e2) = (1.0f32, 1.0f32);
				let decay_length = exc_length >> 1;
				for i in 0..decay_length {
					let e = exc[MAX_PERIOD - decay_length + i];
					e1 += e * e;
					let e = exc[MAX_PERIOD - 2 * decay_length + i];
					e2 += e * e;
				}
				let e1 = math::min(e1, e2);
				math::sqrt(e1 / e2)
			};

			// Shift the history one frame left for the new frame, ignoring the overlap past the
			// buffer's end, which goes unused.
			buf.copy_within(n..DECODE_BUFFER_SIZE, 0);

			// Extrapolate from the end of the excitation with period pitch_index, decaying each
			// period, over a whole MDCT window including both half overlaps.
			let extrapolation_offset = MAX_PERIOD - pitch_index;
			let extrapolation_len = n + OVERLAP;
			let out = DECODE_BUFFER_SIZE - n;
			let mut attenuation = fade * decay;
			let mut s1 = 0.0f32;
			let mut j = 0;
			for i in 0..extrapolation_len {
				if j >= pitch_index {
					j -= pitch_index;
					attenuation *= decay;
				}
				buf[out + i] = attenuation * exc[extrapolation_offset + j];
				// The energy of the decoded signal whose excitation is copied.
				let tmp = buf[DECODE_BUFFER_SIZE - MAX_PERIOD - n + extrapolation_offset + j];
				s1 += tmp * tmp;
				j += 1;
			}

			// The last decoded samples before the overlap seed the synthesis filter, for a
			// continuous signal.
			let mut lpc_mem = [0.0f32; LPC_ORDER];
			for (i, mem) in lpc_mem.iter_mut().enumerate() {
				*mem = buf[out - 1 - i];
			}
			lpc::iir(&mut buf[out..out + extrapolation_len], &lpc, &mut lpc_mem);

			// Attenuate if the synthesis came out louder than expected, as when the signal
			// changes within the window.
			let mut s2 = 0.0f32;
			for &tmp in &buf[out..out + extrapolation_len] {
				s2 += tmp * tmp;
			}
			// Written this way to catch a NaN from the IIR filter too.
			if !(s1 > 0.2 * s2) {
				buf[out..out + extrapolation_len].fill(0.0);
			} else if s1 < s2 {
				let ratio = math::sqrt((s1 + 1.0) / (s2 + 1.0));
				for i in 0..OVERLAP {
					let tmp_g = 1.0 - WINDOW[i] * (1.0 - ratio);
					buf[out + i] *= tmp_g;
				}
				for sample in &mut buf[out + OVERLAP..out + extrapolation_len] {
					*sample *= ratio;
				}
			}
		}
	}

	/// The pitch period of the history, for periodic concealment.
	fn plc_pitch_search(&self) -> usize {
		let mut lp_pitch_buf = [0.0f32; DECODE_BUFFER_SIZE >> 1];
		let channels: [&[f32]; 2] = [&self.decode_mem[0], &self.decode_mem[1]];
		pitch::pitch_downsample(&channels[..self.channels], &mut lp_pitch_buf);
		let pitch_index = pitch::pitch_search(
			&lp_pitch_buf[PLC_PITCH_LAG_MAX >> 1..],
			&lp_pitch_buf,
			DECODE_BUFFER_SIZE - PLC_PITCH_LAG_MAX,
			PLC_PITCH_LAG_MAX - PLC_PITCH_LAG_MIN,
		);
		PLC_PITCH_LAG_MAX - pitch_index
	}

	/// Undo the encoder's pre-emphasis on the frame's `n` new samples, downsampling into
	/// interleaved `pcm`.
	fn deemphasis(&mut self, pcm: &mut [f32], n: usize, accum: bool) {
		let cc = self.channels;
		let downsample = self.downsample;
		let coef0 = PREEMPH;
		for ch in 0..cc {
			let x = &self.decode_mem[ch][DECODE_BUFFER_SIZE - n..DECODE_BUFFER_SIZE];
			let mut m = self.preemph_mem[ch];
			let mut out = pcm[ch..].iter_mut().step_by(cc);
			if downsample > 1 {
				for (j, &x) in x.iter().enumerate() {
					let tmp = x + 1e-30 + m;
					m = coef0 * tmp;
					if j % downsample == 0 {
						let y = out.next().expect("pcm holds the frame");
						*y = if accum {
							*y + (1.0 / CELT_SIG_SCALE) * tmp
						} else {
							(1.0 / CELT_SIG_SCALE) * tmp
						};
					}
				}
			} else if accum {
				for (&x, y) in x.iter().zip(out) {
					let tmp = x + m + 1e-30;
					m = coef0 * tmp;
					*y += (1.0 / CELT_SIG_SCALE) * tmp;
				}
			} else {
				for (&x, y) in x.iter().zip(out) {
					let tmp = x + 1e-30 + m;
					m = coef0 * tmp;
					*y = (1.0 / CELT_SIG_SCALE) * tmp;
				}
			}
			self.preemph_mem[ch] = m;
		}
	}
}

/// Return `buf`, which in debug builds is first filled with NaN so that reading an element the frame
/// never wrote poisons the output and fails the bit-exactness tests.
fn poisoned<const N: usize>(buf: &mut [f32; N]) -> &mut [f32; N] {
	if cfg!(debug_assertions) {
		buf.fill(f32::NAN);
	}
	buf
}

/// Decode each band's time-frequency resolution change.
fn tf_decode(start: usize, end: usize, transient: bool, lm: usize, dec: &mut range::Decoder) -> [i32; BANDS] {
	let mut tf_res = [0; BANDS];
	let mut budget = dec.len() as u32 * 8;
	let mut tell = dec.tell();
	let mut logp = if transient { 2 } else { 4 };
	let tf_select_rsv = lm > 0 && tell + logp < budget;
	budget -= u32::from(tf_select_rsv);
	let mut tf_changed = 0;
	let mut curr = 0;
	for tf in &mut tf_res[start..end] {
		if tell + logp <= budget {
			curr ^= i32::from(dec.bit_logp(logp));
			tell = dec.tell();
			tf_changed |= curr;
		}
		*tf = curr;
		logp = if transient { 4 } else { 5 };
	}
	let row = &TF_SELECT_TABLE[lm];
	let t = 4 * usize::from(transient);
	let changed = tf_changed as usize;
	let tf_select = if tf_select_rsv && row[t + changed] != row[t + 2 + changed] {
		usize::from(dec.bit_logp(1))
	} else {
		0
	};
	for tf in &mut tf_res[start..end] {
		*tf = i32::from(row[t + 2 * tf_select + *tf as usize]);
	}
	tf_res
}
