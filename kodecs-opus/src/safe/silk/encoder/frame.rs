//! Frame encoding, from silk/float/encode_frame_FLP.c and process_gains_FLP.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::MAX_NB_SUBFR;
use super::super::channel::{Coding, SignalType, gains_dequant};
use super::super::fixed::{lshift_sat32, smulwb};
use super::super::tables::QUANTIZATION_OFFSETS_Q10;
use super::dsp::{max_float, min_float};
use super::{
	Channel, FrameControl, LA_PITCH_MAX, LA_SHAPE_MS, MAX_FRAME_LENGTH, N_LEVELS_QGAIN, NB_SPEECH_FRAMES_BEFORE_DTX,
	SPEECH_ACTIVITY_DTX_THRES_Q8,
};
use super::{analysis, dsp, gain, indices, nsq, pulses, range};

/// `MAX_CONSECUTIVE_DTX`: 400 ms.
const MAX_CONSECUTIVE_DTX: i32 = 20;
/// `SILK_FIX_CONST( LBRR_SPEECH_ACTIVITY_THRES, 8 )`, for 0.3.
const LBRR_SPEECH_ACTIVITY_THRES_Q8: i32 = 77;
/// The most bytes a packet holds, as the rate control loop's buffer copy.
const MAX_PACKET_BYTES: usize = 1275;
/// The rate control loop's last iteration.
const MAX_ITER: usize = 6;

const LAMBDA_OFFSET: f32 = 1.2;
const LAMBDA_SPEECH_ACT: f32 = -0.2;
const LAMBDA_DELAYED_DECISIONS: f32 = -0.05;
const LAMBDA_INPUT_QUALITY: f32 = -0.1;
const LAMBDA_CODING_QUALITY: f32 = -0.2;
const LAMBDA_QUANT_OFFSET: f32 = 0.8;

/// The rate control loop's best iteration under the budget, to restore if no later one does
/// better: made only when one is, so most frames never fill its buffer.
struct Lower {
	range: range::Checkpoint,
	/// The range bytes it wrote.
	bytes: [u8; MAX_PACKET_BYTES],
	nsq: nsq::State,
	last_gain_index: i8,
}

/// `silk_encode_do_VAD_FLP`: measure the frame's speech activity and set its VAD and DTX
/// state. `activity` is false when the Opus layer's detector found none.
pub(super) fn encode_do_vad(ch: &mut Channel, activity: bool) {
	let frame_length = ch.config.frame_length;
	let measured = ch.vad.analyze(&ch.input_buf[1..1 + frame_length], ch.config.fs_khz);
	ch.speech_activity_q8 = measured.speech_activity_q8;
	ch.input_tilt_q15 = measured.input_tilt_q15;
	ch.input_quality_bands_q15 = measured.input_quality_bands_q15;
	// When only SILK's detector finds activity, lower it to just under the threshold.
	if !activity && ch.speech_activity_q8 >= SPEECH_ACTIVITY_DTX_THRES_Q8 {
		ch.speech_activity_q8 = SPEECH_ACTIVITY_DTX_THRES_Q8 - 1;
	}

	let frame = ch.n_frames_encoded;
	if ch.speech_activity_q8 < SPEECH_ACTIVITY_DTX_THRES_Q8 {
		ch.indices.signal_type = SignalType::Inactive;
		ch.no_speech_counter += 1;
		if ch.no_speech_counter <= NB_SPEECH_FRAMES_BEFORE_DTX {
			ch.in_dtx = false;
		} else if ch.no_speech_counter > MAX_CONSECUTIVE_DTX + NB_SPEECH_FRAMES_BEFORE_DTX {
			ch.no_speech_counter = NB_SPEECH_FRAMES_BEFORE_DTX;
			ch.in_dtx = false;
		}
		ch.vad_flags[frame] = false;
	} else {
		ch.no_speech_counter = 0;
		ch.in_dtx = false;
		ch.indices.signal_type = SignalType::Unvoiced;
		ch.vad_flags[frame] = true;
	}
}

/// `silk_encode_frame_FLP`: analyze and encode one frame into `range`, searching gains to fit
/// it in `max_bits`, and return the payload's size in bytes so far. Without `range`, only
/// buffer the frame, as prefilling does.
pub(super) fn encode_frame(
	ch: &mut Channel,
	mut range: Option<&mut range::Encoder<'_>>,
	coding: Coding,
	max_bits: i32,
	use_cbr: bool,
) -> usize {
	let config = ch.config;
	let (frame_length, nb_subfr) = (config.frame_length, config.nb_subfr);
	let mut ctrl = FrameControl::new();
	let mut res_pitch = [0.0f32; 2 * MAX_FRAME_LENGTH + LA_PITCH_MAX];

	ch.indices.seed = (ch.frame_counter & 3) as i8;
	ch.frame_counter = ch.frame_counter.wrapping_add(1);

	// The frame starts after the LTP history in x_buf.
	let x_frame = config.ltp_mem_length;

	// Smooth bandwidth transitions.
	ch.lp.filter(&mut ch.input_buf[1..1 + frame_length]);

	// Append the new frame after the shaping look-ahead.
	let new = x_frame + LA_SHAPE_MS * config.fs_khz;
	dsp::short2float(
		&mut ch.x_buf[new..new + frame_length],
		&ch.input_buf[1..1 + frame_length],
	);
	// A tiny signal avoids the cost of denormals.
	for i in 0..8 {
		ch.x_buf[new + i * (frame_length >> 3)] += (1 - (i as i32 & 2)) as f32 * 1e-6;
	}

	if let Some(range) = range.as_deref_mut() {
		analysis::find_pitch_lags(ch, &mut ctrl, &mut res_pitch);
		analysis::noise_shape_analysis(ch, &mut ctrl, &res_pitch[x_frame..]);
		analysis::find_pred_coefs(ch, &mut ctrl, &res_pitch, coding);
		process_gains(ch, &mut ctrl, coding);
		lbrr_encode(ch, &mut ctrl, coding);

		// The loop over quantization and entropy coding that controls the rate.
		let subfr_length = config.subfr_length;
		let x_frame_range = x_frame..x_frame + frame_length;

		// For CBR, 5 bits under budget is close enough; for VBR, up to 25% under the cap after
		// busting it at first.
		let bits_margin = if use_cbr { 5 } else { max_bits / 4 };

		let mut gain_mult_q8: i16 = 1 << 8;
		let mut found_lower = false;
		let mut found_upper = false;
		let mut gains_id = gain::id(&ch.indices.gains[..nb_subfr]);
		let mut gains_id_lower = -1;
		let mut gains_id_upper = -1;
		let (mut n_bits_lower, mut n_bits_upper, mut gain_mult_lower, mut gain_mult_upper) = (0, 0, 0, 0);
		let mut gain_lock = [false; MAX_NB_SUBFR];
		let mut best_gain_mult = [0i16; MAX_NB_SUBFR];
		let mut best_sum = [0i32; MAX_NB_SUBFR];
		let mut gains_q16 = [0i32; MAX_NB_SUBFR];

		// The input state each iteration starts from.
		let range_copy = range.checkpoint();
		let nsq_copy = ch.nsq.clone();
		let seed_copy = ch.indices.seed;
		let ec_prev_copy = ch.ec_prev;
		// The output of the best iteration under the budget, saved only once one is.
		let mut lower: Option<Lower> = None;
		// The state the last iteration started from.
		let mut range_last = None;

		let mut iter = 0;
		loop {
			let n_bits = if gains_id == gains_id_lower {
				n_bits_lower
			} else if gains_id == gains_id_upper {
				n_bits_upper
			} else {
				if iter > 0 {
					range.restore(&range_copy);
					ch.nsq = nsq_copy.clone();
					ch.indices.seed = seed_copy;
					ch.ec_prev = ec_prev_copy;
				}

				nsq::quantize(
					&config,
					&ctrl,
					&mut ch.indices,
					&mut ch.nsq,
					&mut ch.pulses,
					&ch.x_buf[x_frame_range.clone()],
				);

				if iter == MAX_ITER && !found_lower {
					range_last = Some(range.checkpoint());
				}

				indices::encode(range, &ch.indices, &config, &mut ch.ec_prev, coding);
				pulses::encode(
					range,
					ch.indices.signal_type,
					ch.indices.quant_offset_type,
					&mut ch.pulses,
					frame_length,
				);
				let mut n_bits = range.tell() as i32;

				// Damage control if the last iteration still busts the budget.
				if iter == MAX_ITER && !found_lower && n_bits > max_bits {
					range.restore(range_last.as_ref().expect("saved before encoding"));

					// Keep the previous frame's gains.
					ch.shape.last_gain_index = ctrl.last_gain_index_prev;
					ch.indices.gains[..nb_subfr].fill(4);
					if coding != Coding::Conditional {
						ch.indices.gains[0] = ctrl.last_gain_index_prev;
					}
					ch.ec_prev = ec_prev_copy;
					// And no pulses.
					ch.pulses[..frame_length].fill(0);

					indices::encode(range, &ch.indices, &config, &mut ch.ec_prev, coding);
					pulses::encode(
						range,
						ch.indices.signal_type,
						ch.indices.quant_offset_type,
						&mut ch.pulses,
						frame_length,
					);
					n_bits = range.tell() as i32;
				}

				if !use_cbr && iter == 0 && n_bits <= max_bits {
					break;
				}
				n_bits
			};

			if iter == MAX_ITER {
				if found_lower && (gains_id == gains_id_lower || n_bits > max_bits) {
					// Restore the output of an earlier iteration that met the budget.
					let lower = lower.take().expect("saved with found_lower");
					range.restore(&lower.range);
					let written = range.range_written_mut();
					let len = written.len();
					written.copy_from_slice(&lower.bytes[..len]);
					ch.nsq = lower.nsq;
					ch.shape.last_gain_index = lower.last_gain_index;
				}
				break;
			}

			if n_bits > max_bits {
				if !found_lower && iter >= 2 {
					// Trade distortion for rate, and forget the previous "upper" results.
					ctrl.lambda = max_float(ctrl.lambda * 1.5, 1.5);
					// Less dithering helps to hit the target.
					ch.indices.quant_offset_type = 0;
					found_upper = false;
					gains_id_upper = -1;
				} else {
					found_upper = true;
					n_bits_upper = n_bits;
					gain_mult_upper = i32::from(gain_mult_q8);
					gains_id_upper = gains_id;
				}
			} else if n_bits < max_bits - bits_margin {
				found_lower = true;
				n_bits_lower = n_bits;
				gain_mult_lower = i32::from(gain_mult_q8);
				if gains_id != gains_id_lower {
					gains_id_lower = gains_id;
					// Save the output.
					let written = range.range_written();
					let mut bytes = [0; MAX_PACKET_BYTES];
					bytes[..written.len()].copy_from_slice(written);
					lower = Some(Lower {
						range: range.checkpoint(),
						bytes,
						nsq: ch.nsq.clone(),
						last_gain_index: ch.shape.last_gain_index,
					});
				}
			} else {
				// Close enough.
				break;
			}

			if !found_lower && n_bits > max_bits {
				for i in 0..nb_subfr {
					let sum: i32 = ch.pulses[i * subfr_length..(i + 1) * subfr_length]
						.iter()
						.map(|&p| i32::from(p).abs())
						.sum();
					if iter == 0 || (sum < best_sum[i] && !gain_lock[i]) {
						best_sum[i] = sum;
						best_gain_mult[i] = gain_mult_q8;
					} else {
						gain_lock[i] = true;
					}
				}
			}
			if !(found_lower && found_upper) {
				// Follow the high-rate rate/distortion curve.
				gain_mult_q8 = if n_bits > max_bits {
					1024.min(i32::from(gain_mult_q8) * 3 / 2)
				} else {
					64.max(i32::from(gain_mult_q8) * 4 / 5)
				} as i16;
			} else {
				// Interpolate, staying within the middle half of the range (gain_mult_upper is the
				// lower multiplier).
				gain_mult_q8 = (gain_mult_lower
					+ ((gain_mult_upper - gain_mult_lower) * (max_bits - n_bits_lower)) / (n_bits_upper - n_bits_lower))
					as i16;
				let high = gain_mult_lower + ((gain_mult_upper - gain_mult_lower) >> 2);
				let low = gain_mult_upper - ((gain_mult_upper - gain_mult_lower) >> 2);
				if i32::from(gain_mult_q8) > high {
					gain_mult_q8 = high as i16;
				} else if i32::from(gain_mult_q8) < low {
					gain_mult_q8 = low as i16;
				}
			}

			for i in 0..nb_subfr {
				let mult = if gain_lock[i] { best_gain_mult[i] } else { gain_mult_q8 };
				gains_q16[i] = lshift_sat32(smulwb(ctrl.gains_unq_q16[i], mult.into()), 8);
			}

			ch.shape.last_gain_index = ctrl.last_gain_index_prev;
			gain::quantize(
				&mut ch.indices.gains[..nb_subfr],
				&mut gains_q16[..nb_subfr],
				&mut ch.shape.last_gain_index,
				coding == Coding::Conditional,
			);
			gains_id = gain::id(&ch.indices.gains[..nb_subfr]);

			// The quantized gains, back in Q0.
			for (gain, &q16) in ctrl.gains.iter_mut().zip(&gains_q16[..nb_subfr]) {
				*gain = q16 as f32 / 65536.0;
			}
			iter += 1;
		}
	}

	// Slide the analysis buffer by one frame.
	ch.x_buf
		.copy_within(frame_length..frame_length + x_frame + LA_SHAPE_MS * config.fs_khz, 0);

	let Some(range) = range else {
		return 0;
	};

	// For the next frame.
	ch.prev_lag = ctrl.pitch_l[nb_subfr - 1];
	ch.prev_signal_type = ch.indices.signal_type;

	ch.first_frame_after_reset = false;
	((range.tell() + 7) >> 3) as usize
}

/// `silk_LBRR_encode_FLP`: quantize a redundant copy of the frame at coarser gains, if this
/// packet carries LBRR and the frame is active enough.
fn lbrr_encode(ch: &mut Channel, ctrl: &mut FrameControl, coding: Coding) {
	if !ch.lbrr_enabled || ch.speech_activity_q8 <= LBRR_SPEECH_ACTIVITY_THRES_Q8 {
		return;
	}
	let config = ch.config;
	let nb_subfr = config.nb_subfr;
	let frame = ch.n_frames_encoded;
	ch.lbrr_flags[frame] = true;

	// Start from the regular encoding's quantizer state and indices.
	let mut nsq_lbrr = ch.nsq.clone();
	ch.indices_lbrr[frame] = ch.indices;
	let indices = &mut ch.indices_lbrr[frame];

	let temp_gains = ctrl.gains;

	if frame == 0 || !ch.lbrr_flags[frame - 1] {
		// The first LBRR frame of a run: raise the gains toward the LBRR target rate.
		ch.lbrr_prev_last_gain_index = ch.shape.last_gain_index;
		indices.gains[0] = (i32::from(indices.gains[0]) + ch.lbrr_gain_increases) as i8;
		indices.gains[0] = i32::from(indices.gains[0]).min(N_LEVELS_QGAIN - 1) as i8;
	}

	// Dequantize as the decoder will.
	let mut gains_q16 = [0i32; MAX_NB_SUBFR];
	gains_dequant(
		&mut gains_q16[..nb_subfr],
		&indices.gains[..nb_subfr],
		&mut ch.lbrr_prev_last_gain_index,
		coding == Coding::Conditional,
	);
	for (gain, &q16) in ctrl.gains.iter_mut().zip(&gains_q16[..nb_subfr]) {
		*gain = q16 as f32 * (1.0 / 65536.0);
	}

	let x_frame = config.ltp_mem_length..config.ltp_mem_length + config.frame_length;
	nsq::quantize(
		&config,
		ctrl,
		indices,
		&mut nsq_lbrr,
		&mut ch.pulses_lbrr[frame],
		&ch.x_buf[x_frame],
	);

	ctrl.gains = temp_gains;
}

/// `silk_process_gains_FLP`: limit, quantize, and weigh the frame's gains, and set the
/// quantizer's offset and rate/distortion tradeoff.
pub(super) fn process_gains(ch: &mut Channel, ctrl: &mut FrameControl, coding: Coding) {
	let config = &ch.config;
	let nb_subfr = config.nb_subfr;
	let voiced = ch.indices.signal_type == SignalType::Voiced;

	// Lower the gains when the LTP coding gain is high.
	if voiced {
		let s = 1.0 - 0.5 * dsp::sigmoid(0.25 * (ctrl.ltp_pred_cod_gain - 12.0));
		for gain in &mut ctrl.gains[..nb_subfr] {
			*gain *= s;
		}
	}

	// Limit the quantized signal.
	let inv_max_sqr_val = (2.0f64.powf(f64::from(0.33f32 * (21.0 - ch.snr_db_q7 as f32 * (1.0 / 128.0))))
		/ config.subfr_length as f64) as f32;

	for k in 0..nb_subfr {
		// A soft limit on the ratio of residual energy to squared gain.
		let gain = ctrl.gains[k];
		let gain = f64::from(gain * gain + ctrl.res_nrg[k] * inv_max_sqr_val).sqrt() as f32;
		ctrl.gains[k] = min_float(gain, 32767.0);
	}

	let mut gains_q16 = [0i32; MAX_NB_SUBFR];
	for (q16, &gain) in gains_q16.iter_mut().zip(&ctrl.gains[..nb_subfr]) {
		*q16 = (gain * 65536.0) as i32;
	}

	// Keep the unquantized gains and the gain index, for the rate control loop.
	ctrl.gains_unq_q16[..nb_subfr].copy_from_slice(&gains_q16[..nb_subfr]);
	ctrl.last_gain_index_prev = ch.shape.last_gain_index;

	gain::quantize(
		&mut ch.indices.gains[..nb_subfr],
		&mut gains_q16[..nb_subfr],
		&mut ch.shape.last_gain_index,
		coding == Coding::Conditional,
	);

	for (gain, &q16) in ctrl.gains.iter_mut().zip(&gains_q16[..nb_subfr]) {
		*gain = q16 as f32 / 65536.0;
	}

	// A larger offset for voiced frames with low LTP coding gain or high tilt (low-pass).
	if voiced {
		ch.indices.quant_offset_type = if ctrl.ltp_pred_cod_gain + ch.input_tilt_q15 as f32 * (1.0 / 32768.0) > 1.0 {
			0
		} else {
			1
		};
	}

	let quant_offset =
		f32::from(QUANTIZATION_OFFSETS_Q10[ch.indices.signal_type.voiced_index()][ch.indices.quant_offset_type])
			/ 1024.0;
	ctrl.lambda = LAMBDA_OFFSET
		+ LAMBDA_DELAYED_DECISIONS * config.n_states_delayed_decision as f32
		+ LAMBDA_SPEECH_ACT * ch.speech_activity_q8 as f32 * (1.0 / 256.0)
		+ LAMBDA_INPUT_QUALITY * ctrl.input_quality
		+ LAMBDA_CODING_QUALITY * ctrl.coding_quality
		+ LAMBDA_QUANT_OFFSET * quant_offset;
	debug_assert!(ctrl.lambda > 0.0 && ctrl.lambda < 2.0);
}
