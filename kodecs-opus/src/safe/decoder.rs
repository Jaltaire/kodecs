//! The scalar float Opus stream decoder, from libopus 1.6.1's src/opus_decoder.c.
//! Copyright (c) 2010-2011 Xiph.Org Foundation and Skype Limited.

use super::celt::{self, Frame, WINDOW};
use super::packet::{Bandwidth, Mode, Packet, SampleRate, Toc};
use super::{Error, range, silk, soft_clip};

const MAX_5_MS_STEREO: usize = 2 * 48_000 / 200;
const MAX_10_MS_STEREO: usize = 2 * 48_000 / 100;
const SILK_BANDS: usize = 17;

/// A single mono or coupled stream inside a multistream decoder.
pub(super) struct Stream {
	pub(super) channels: usize,
	pub(super) gain: f32,
	rate: usize,
	celt: celt::Decoder,
	silk: silk::Decoder,
	silk_control: silk::Control,
	frame_size: usize,
	stream_channels: usize,
	previous_mode: Option<Mode>,
	/// The previous frame ended with SILK-to-CELT redundancy. CELT now owns the overlap.
	previous_redundancy: bool,
	/// The last frame's final range, or 0 when it was concealed.
	final_range: u32,
	/// Each channel's soft clipping curve, carried into the next packet (`softclip_mem`).
	soft_clip: [f32; 2],
}

impl Stream {
	pub(super) fn new(rate: SampleRate, channels: usize) -> Result<Self, Error> {
		let celt = celt::Decoder::new(rate, channels)?;
		let rate = rate as usize;
		Ok(Self {
			channels,
			gain: 1.0,
			rate,
			celt,
			silk: silk::Decoder::new(),
			silk_control: silk::Control {
				api_channels: channels,
				api_rate: rate as i32,
				internal_channels: 0,
				internal_rate: 0,
				payload_ms: 0,
			},
			frame_size: rate / 400,
			stream_channels: channels,
			previous_mode: None,
			previous_redundancy: false,
			final_range: 0,
			soft_clip: [0.0; 2],
		})
	}

	pub(super) fn reset(&mut self) {
		self.celt.reset();
		self.silk.reset();
		self.frame_size = self.rate / 400;
		self.stream_channels = self.channels;
		self.previous_mode = None;
		self.previous_redundancy = false;
		self.final_range = 0;
		self.soft_clip = [0.0; 2];
	}

	/// The range coder's state after the last frame, as `OPUS_GET_FINAL_RANGE` reports it.
	pub(super) fn final_range(&self) -> u32 {
		self.final_range
	}

	/// Decode a validated packet, or fill `pcm` with concealment when the packet was lost.
	///
	/// With `soft_clip`, a received packet's output is soft clipped into [-1, 1], continuing the
	/// curve the last soft clipped packet ended on; without it, that curve is forgotten. A lost
	/// packet is neither clipped nor forgets the curve, as in libopus.
	pub(super) fn decode(
		&mut self,
		packet: Option<&Packet<'_>>,
		pcm: &mut [f32],
		soft_clip: bool,
	) -> Result<(), Error> {
		let Some(packet) = packet else {
			return self.conceal(pcm);
		};
		let toc = packet.toc();
		self.frame_size = pcm.len() / self.channels / packet.frames().len();
		self.stream_channels = toc.channels();
		for (frame, out) in packet
			.frames()
			.zip(pcm.chunks_exact_mut(self.frame_size * self.channels))
		{
			if frame.len() <= 1 {
				// A zero- or one-byte payload triggers DTX using the previous mode. Still use
				// the new TOC's frame size and channel count, as for any received packet.
				self.conceal(out)?;
			} else {
				self.decode_frame(Some((toc, frame)), out)?;
			}
		}
		if soft_clip {
			soft_clip::apply(pcm, self.channels, &mut self.soft_clip);
		} else {
			self.soft_clip = [0.0; 2];
		}
		Ok(())
	}

	fn conceal(&mut self, pcm: &mut [f32]) -> Result<(), Error> {
		let mut written = 0;
		while written < pcm.len() {
			written += self.decode_frame(None, &mut pcm[written..])? * self.channels;
		}
		Ok(())
	}

	/// Decode one Opus frame, or conceal part of a loss. The caller fills any remaining gap.
	fn decode_frame(&mut self, coded: Option<(Toc, &[u8])>, pcm: &mut [f32]) -> Result<usize, Error> {
		let f20 = self.rate / 50;
		let (f10, f5, f2_5) = (f20 / 2, f20 / 4, f20 / 8);
		let mut samples = (pcm.len() / self.channels).min(self.frame_size);
		let mode = if let Some((toc, _)) = coded {
			toc.mode()
		} else {
			let Some(previous) = self.previous_mode else {
				pcm[..samples * self.channels].fill(0.0);
				self.final_range = 0;
				return Ok(samples);
			};
			let mode = if self.previous_redundancy { Mode::Celt } else { previous };
			// Both codecs conceal at most 20 ms at once. CELT also rounds 7.5 ms down to
			// 5 ms, whereas SILK can generate 10 ms and copy only the requested prefix.
			samples = match samples {
				n if n >= f20 => f20,
				n if n > f10 => f10,
				n if n < f10 && n > f5 && mode != Mode::Silk => f5,
				n => n,
			};
			mode
		};
		let pcm = &mut pcm[..samples * self.channels];

		let mut transition = coded.is_some()
			&& self.previous_mode.is_some_and(|previous| {
				if mode == Mode::Celt {
					previous != Mode::Celt && !self.previous_redundancy
				} else {
					previous == Mode::Celt
				}
			});
		// The previous mode's concealed audio to fade in from, when the mode changes.
		let transition_len = f5.min(samples) * self.channels;
		let mut transition_pcm = None;
		if transition && mode == Mode::Celt {
			let buf = transition_pcm.insert([0.0; MAX_5_MS_STEREO]);
			self.decode_frame(None, &mut buf[..transition_len])?;
		}

		let mut range = coded.map(|(_, data)| range::Decoder::new(data));
		if mode != Mode::Celt {
			if self.previous_mode == Some(Mode::Celt) {
				self.silk.reset();
			}
			if let Some((toc, _)) = coded {
				self.silk_control.internal_channels = self.stream_channels;
				self.silk_control.internal_rate = match toc.bandwidth() {
					Bandwidth::Narrow => 8000,
					Bandwidth::Medium => 12000,
					_ => 16000,
				};
			}
			self.decode_silk(range.as_mut(), pcm, samples)?;
		}

		let mut celt_frame = Frame::Lost;
		let mut redundancy = None;
		// The shared range coder's state once SILK and the redundancy header are read.
		let mut silk_range = 0;
		// The main layers' bytes, without redundancy; libopus reports no final range for 1 or less.
		let mut main_len = 0;
		if let (Some((_, data)), Some(range)) = (coded, &mut range) {
			main_len = data.len();
			if let Some((celt_to_silk, bytes)) = redundancy_header(mode, range, data.len()) {
				if let Some(len) = data
					.len()
					.checked_sub(bytes)
					.filter(|&len| len * 8 >= range.tell() as usize)
				{
					range.truncate(len);
					main_len = len;
					redundancy = Some((celt_to_silk, &data[len..]));
					transition = false;
				} else {
					// A malformed size is handled like an empty CELT layer in libopus.
					range.truncate(0);
					main_len = 0;
				}
			}
			silk_range = range.range();
			celt_frame = Frame::Coded(range);
		}
		if transition && mode != Mode::Celt {
			let buf = transition_pcm.insert([0.0; MAX_5_MS_STEREO]);
			self.decode_frame(None, &mut buf[..transition_len])?;
		}

		if let Some((toc, _)) = coded {
			self.celt.set_end_band(match toc.bandwidth() {
				Bandwidth::Narrow => 13,
				Bandwidth::Medium | Bandwidth::Wide => 17,
				Bandwidth::SuperWide => 19,
				Bandwidth::Full => 21,
			});
		}
		self.celt.set_stream_channels(self.stream_channels);

		let split = f2_5 * self.channels;
		let mut redundant_buf = redundancy.map(|_| [0.0; MAX_5_MS_STEREO]);
		let mut redundant_range = 0;
		if let (Some((true, data)), Some(buf)) = (redundancy, &mut redundant_buf) {
			let redundant_pcm = &mut buf[..2 * split];
			self.celt.set_start_band(0);
			// Only the primary layer's error is reported by libopus. CELT still writes the
			// redundancy audio when its bit budget is exhausted.
			let _ = self
				.celt
				.decode(Frame::Coded(&mut range::Decoder::new(data)), redundant_pcm, f5, false);
			redundant_range = self.celt.final_range();
		}

		self.celt
			.set_start_band(if mode == Mode::Celt { 0 } else { SILK_BANDS });
		let mut main_range = silk_range;
		let celt_result = if mode != Mode::Silk {
			if self.previous_mode.is_some_and(|previous| previous != mode) && !self.previous_redundancy {
				self.celt.reset();
			}
			let result = self.celt.decode(celt_frame, pcm, samples.min(f20), mode != Mode::Celt);
			main_range = self.celt.final_range();
			result
		} else {
			// Let the CELT MDCT fade out the last hybrid frame's overlap.
			if self.previous_mode == Some(Mode::Hybrid)
				&& !(self.previous_redundancy && matches!(redundancy, Some((true, _))))
			{
				self.celt.set_start_band(0);
				let _ = self
					.celt
					.decode(Frame::Coded(&mut range::Decoder::new(&[0xff; 2])), pcm, f2_5, true);
			}
			Ok(samples)
		};

		if let (Some((celt_to_silk, data)), Some(buf)) = (redundancy, &mut redundant_buf) {
			let redundant_pcm = &mut buf[..2 * split];
			if !celt_to_silk {
				self.celt.reset();
				self.celt.set_start_band(0);
				let _ = self
					.celt
					.decode(Frame::Coded(&mut range::Decoder::new(data)), redundant_pcm, f5, false);
				redundant_range = self.celt.final_range();
				let tail = pcm.len() - split;
				self.fade(&mut pcm[tail..], &redundant_pcm[split..], true);
			} else if self.previous_mode != Some(Mode::Silk) || self.previous_redundancy {
				pcm[..split].copy_from_slice(&redundant_pcm[..split]);
				self.fade(&mut pcm[split..2 * split], &redundant_pcm[split..], false);
			}
		}
		if let Some(buf) = &transition_pcm {
			let transition_pcm = &buf[..transition_len];
			if samples >= f5 {
				pcm[..split].copy_from_slice(&transition_pcm[..split]);
				self.fade(&mut pcm[split..2 * split], &transition_pcm[split..], false);
			} else {
				self.fade(&mut pcm[..split], transition_pcm, false);
			}
		}

		if self.gain != 1.0 {
			for sample in pcm {
				*sample *= self.gain;
			}
		}
		self.final_range = if main_len > 1 { main_range ^ redundant_range } else { 0 };
		self.previous_mode = Some(mode);
		self.previous_redundancy = matches!(redundancy, Some((false, _)));
		celt_result.map(|_| samples)
	}

	fn decode_silk(
		&mut self,
		range: Option<&mut range::Decoder<'_>>,
		pcm: &mut [f32],
		samples: usize,
	) -> Result<(), Error> {
		self.silk_control.payload_ms = (1000 * samples / self.rate).max(10) as u32;
		if samples >= self.rate / 100 {
			return self.decode_silk_into(range, pcm, samples);
		}
		// SILK codes at least 10 ms, so a shorter concealment decodes that much aside.
		let mut short = [0.0; MAX_10_MS_STEREO];
		self.decode_silk_into(range, &mut short, samples)?;
		pcm.copy_from_slice(&short[..pcm.len()]);
		Ok(())
	}

	/// Decode `samples` per channel, or at least 10 ms, into `out`.
	fn decode_silk_into(
		&mut self,
		mut range: Option<&mut range::Decoder<'_>>,
		out: &mut [f32],
		samples: usize,
	) -> Result<(), Error> {
		let mut done = 0;
		while done < samples {
			let offset = done * self.channels;
			match self
				.silk
				.decode(&self.silk_control, done == 0, range.as_deref_mut(), &mut out[offset..])
			{
				Ok(n) => done += n,
				Err(_) if range.is_none() => {
					// A concealment failure is silent, and never fatal.
					out[offset..samples * self.channels].fill(0.0);
					break;
				}
				Err(_) => return Err(Error::Internal),
			}
		}
		Ok(())
	}

	fn fade(&self, pcm: &mut [f32], other: &[f32], toward_other: bool) {
		let step = 48_000 / self.rate;
		for (index, (pcm, other)) in pcm
			.chunks_exact_mut(self.channels)
			.zip(other.chunks_exact(self.channels))
			.enumerate()
		{
			let window = WINDOW[index * step];
			let weight = window * window;
			for (sample, &other) in pcm.iter_mut().zip(other) {
				let (from, to) = if toward_other {
					(*sample, other)
				} else {
					(other, *sample)
				};
				*sample = weight * to + (1.0 - weight) * from;
			}
		}
	}
}

/// The direction and length of an optional redundant CELT frame at the end of the payload.
fn redundancy_header(mode: Mode, range: &mut range::Decoder<'_>, len: usize) -> Option<(bool, usize)> {
	let hybrid = mode == Mode::Hybrid;
	if mode == Mode::Celt || range.tell() as usize + 17 + 20 * usize::from(hybrid) > len * 8 {
		return None;
	}
	if hybrid && !range.bit_logp(12) {
		return None;
	}
	let celt_to_silk = range.bit_logp(1);
	let bytes = if hybrid {
		range.uint(256) as usize + 2
	} else {
		len - (range.tell() as usize).div_ceil(8)
	};
	Some((celt_to_silk, bytes))
}
