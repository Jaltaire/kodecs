//! Soft clipping and 16-bit conversion of float PCM, from libopus 1.6.1's src/opus.c and
//! celt/float_cast.h.
//! Copyright (c) 2011 Xiph.Org Foundation and Skype Limited.

use super::math::{CELT_SIG_SCALE, float2int};

/// Soft clip interleaved `pcm` of `channels` channels into [-1, 1], as `opus_pcm_soft_clip`
/// does, carrying each channel's curve in `memory` from one call to the next.
///
/// Each excursion past full scale, from the zero crossing before it to the one after, bends
/// by `x + a * x * x` with `a` chosen so that its peak lands on full scale. Samples first clamp
/// to [-2, 2], the curve's domain.
pub(super) fn apply(pcm: &mut [f32], channels: usize, memory: &mut [f32; 2]) {
	let len = pcm.len() / channels;
	if channels == 0 || len == 0 {
		return;
	}
	for sample in pcm.iter_mut() {
		*sample = fmin(2.0, fmax(-2.0, *sample));
	}
	for (channel, memory) in memory.iter_mut().enumerate().take(channels) {
		let at = |index: usize| index * channels + channel;
		let mut a = *memory;
		// Continue the previous call's curve until the signal crosses zero, so no step appears.
		for index in 0..len {
			let x = pcm[at(index)];
			if x * a >= 0.0 {
				break;
			}
			pcm[at(index)] = x + a * x * x;
		}

		let mut current = 0;
		let first = pcm[at(0)];
		loop {
			let Some(peak) = (current..len).find(|&index| {
				let x = pcm[at(index)];
				x > 1.0 || x < -1.0
			}) else {
				a = 0.0;
				break;
			};
			let x = pcm[at(peak)];
			let mut peak_pos = peak;
			let mut start = peak;
			let mut end = peak;
			let mut max = x.abs();
			while start > 0 && x * pcm[at(start - 1)] >= 0.0 {
				start -= 1;
			}
			while end < len && x * pcm[at(end)] >= 0.0 {
				if pcm[at(end)].abs() > max {
					max = pcm[at(end)].abs();
					peak_pos = end;
				}
				end += 1;
			}
			// The excursion began before this call, with no zero crossing to start from.
			let special = start == 0 && x * pcm[at(0)] >= 0.0;

			a = (max - 1.0) / (max * max);
			// 2^-22 more keeps fast-math builds of libopus within full scale.
			a += a * 2.4e-7;
			if x > 0.0 {
				a = -a;
			}
			for index in start..end {
				let x = pcm[at(index)];
				pcm[at(index)] = x + a * x * x;
			}

			if special && peak_pos >= 2 {
				// Ramp from the first sample to the peak, so the call's first sample keeps its value.
				let mut offset = first - pcm[at(0)];
				let delta = offset / peak_pos as f32;
				for index in current..peak_pos {
					offset -= delta;
					let x = pcm[at(index)] + offset;
					pcm[at(index)] = fmax(-1.0, fmin(1.0, x));
				}
			}
			current = end;
			if current == len {
				break;
			}
		}
		*memory = a;
	}
}

/// Convert a float sample to 16 bits as libopus's `FLOAT2INT16` does: scale, clamp to the
/// 16-bit range, and round to nearest even. NaN converts to -32768.
pub(super) fn float2int16(sample: f32) -> i16 {
	let scaled = fmin(fmax(sample * CELT_SIG_SCALE, -32_768.0), 32_767.0);
	float2int(scaled) as i16
}

/// libopus's `FMAX`, which returns `b` when either is NaN.
fn fmax(a: f32, b: f32) -> f32 {
	if a > b { a } else { b }
}

/// libopus's `FMIN`, which returns `b` when either is NaN.
fn fmin(a: f32, b: f32) -> f32 {
	if a < b { a } else { b }
}

#[cfg(test)]
mod tests {
	use super::*;

	/// One second of a 220 Hz sine at `amplitude`, interleaved over `channels` with each
	/// channel's phase offset.
	fn sine(amplitude: f32, channels: usize) -> Vec<f32> {
		(0..48_000 * channels)
			.map(|index| {
				let (frame, channel) = (index / channels, index % channels);
				let phase = (frame as f32 * 220.0 / 48_000.0 + channel as f32 * 0.25) * std::f32::consts::TAU;
				amplitude * phase.sin()
			})
			.collect()
	}

	#[test]
	fn leaves_full_scale_alone() {
		for channels in [1, 2] {
			let input = sine(1.0, channels);
			let mut pcm = input.clone();
			let mut memory = [0.0; 2];
			apply(&mut pcm, channels, &mut memory);
			assert_eq!(pcm, input);
			assert_eq!(memory, [0.0; 2]);
		}
	}

	#[test]
	fn bends_overshoot_into_full_scale() {
		for channels in [1, 2] {
			for amplitude in [1.01, 1.5, 2.0, 3.0] {
				let input = sine(amplitude, channels);
				let mut pcm = input.clone();
				let mut memory = [0.0; 2];
				apply(&mut pcm, channels, &mut memory);
				let peak = pcm.iter().fold(0.0f32, |peak, x| peak.max(x.abs()));
				assert!(peak <= 1.0, "{amplitude} peaks at {peak}");
				assert!(peak > 0.999, "{amplitude} peaks at {peak}");
				// Every sample keeps its sign and no sample grows.
				for (&x, &y) in input.iter().zip(&pcm) {
					assert!(x * y >= 0.0 && y.abs() <= x.abs().min(2.0), "{x} became {y}");
				}
			}
		}
	}

	#[test]
	fn carries_the_curve_across_calls() {
		let input = sine(1.5, 1);
		let mut whole = input.clone();
		apply(&mut whole, 1, &mut [0.0; 2]);

		// A split inside an excursion past full scale: 220 Hz peaks at sample 54.
		let mut split = input.clone();
		let mut memory = [0.0; 2];
		let (head, tail) = split.split_at_mut(60);
		apply(head, 1, &mut memory);
		assert!(memory[0] < 0.0, "the curve ended on a positive excursion: {memory:?}");
		apply(tail, 1, &mut memory);
		// The tail continues the curve rather than starting from the raw signal.
		assert!(split[60..120].iter().all(|x| x.abs() <= 1.0));
		assert_eq!(split[120..], whole[120..]);
	}

	#[test]
	fn clamps_to_the_curve_domain() {
		let mut pcm = [0.0, 5.0, 0.0, -5.0, 0.0];
		let mut memory = [0.0; 2];
		apply(&mut pcm, 1, &mut memory);
		// Clamped to 2, each peak bends to just inside full scale, by the curve's 2^-22 margin.
		for (actual, expected) in pcm.iter().zip([0.0, 1.0, 0.0, -1.0, 0.0f32]) {
			assert!(actual.abs() <= 1.0 && (actual - expected).abs() < 1e-6, "{pcm:?}");
		}
	}

	#[test]
	fn ignores_empty_input() {
		let mut memory = [0.25, -0.25];
		apply(&mut [], 2, &mut memory);
		apply(&mut [1.5], 2, &mut memory);
		assert_eq!(memory, [0.25, -0.25]);
	}

	#[test]
	fn converts_like_float2int16() {
		let cases = [
			(0.0, 0),
			(-0.0, 0),
			(1.0, 32_767),
			(-1.0, -32_768),
			(2.0, 32_767),
			(-2.0, -32_768),
			(f32::INFINITY, 32_767),
			(f32::NEG_INFINITY, -32_768),
			(f32::NAN, -32_768),
			(0.5 / 32_768.0, 0),
			(1.5 / 32_768.0, 2),
			(-2.5 / 32_768.0, -2),
			(32_766.5 / 32_768.0, 32_766),
			(-32_767.5 / 32_768.0, -32_768),
		];
		for (sample, expected) in cases {
			assert_eq!(float2int16(sample), expected, "{sample:e}");
		}
	}
}
