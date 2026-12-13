//! POC is a timestamp only when the stream declares a proportional clock.
//!
//! kodecs-h264 owns AVC syntax and kodecs-h265 HEVC syntax. Only owned POC state
//! survives between calls.

use std::sync::Arc;

use bytes::Bytes;
/// Keep explicit PTS in the source scale and inferred POC times in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timestamp {
	/// An explicit 90 kHz presentation time.
	Ticks(u64),
	/// A timestamp reconstructed from the proportional POC clock.
	Micros(u64),
}
impl Timestamp {
	fn parts(self) -> (u64, u64) {
		match self {
			Self::Ticks(n) => (n, 90_000),
			Self::Micros(n) => (n, 1_000_000),
		}
	}
	/// Presentation time in whole microseconds, rounded down.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "u64 timestamp units scaled to microseconds fit u128 and the timescale is fixed"
	)]
	pub fn micros(self) -> u128 {
		let (value, scale) = self.parts();
		u128::from(value) * 1_000_000 / u128::from(scale)
	}
}

use super::Unit;
use crate::error::{Result, malformed};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Rate {
	numerator: u64,
	denominator: u32,
}

impl Rate {
	/// A clock of `numerator / denominator` seconds per POC step; `None` unless both are
	/// positive, as the VUI requires (E.2.1), so a malformed one signals no clock.
	fn new(numerator: u64, denominator: u32) -> Option<Self> {
		(numerator > 0 && denominator > 0).then_some(Self { numerator, denominator })
	}
}

#[derive(Clone, Copy)]
struct Anchor {
	poc: i64,
	pts: Timestamp,
	rate: Rate,
}

#[derive(Default)]
/// Picture order and parameter-set state for one elementary stream.
pub struct Clock {
	/// Whether the stream signals proportional POC timing.
	pub temporal_poc: bool,
	avc: AvcPoc,
	hevc: Option<HevcPoc>,
	anchor: Option<Anchor>,
	/// Updated in place as each access unit parses, since kodecs-h264's parser has no `Clone` to
	/// stage an update with, and dropped when a parameter set fails.
	avc_ctx: Option<kodecs_h264::Parser>,
	hevc_ctx: Option<Arc<kodecs_h265::Parser>>,
	hevc_update: Option<Option<Arc<kodecs_h265::Parser>>>,
	/// The retained parameter-set revision last offered by [`bootstrap`](Self::bootstrap).
	bootstrapped: Option<u64>,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "POC differences are widened to i128 and rates are nonzero, with checked scaling"
)]
impl Clock {
	/// Reset picture order and anchors while retaining known parameter sets.
	pub fn reset(&mut self) {
		self.avc = AvcPoc::default();
		self.hevc = None;
		self.anchor = None;
		self.hevc_update = None;
	}

	/// Whether to parse the splitter's retained parameter sets, at `revision`, ahead of the next
	/// access unit. Only a clock without a parser context needs them, and each revision is offered
	/// once: sets the parser refuses would otherwise be re-parsed for every picture until new ones
	/// arrive. Sets carried inline in an access unit are always parsed.
	pub fn bootstrap(&mut self, revision: u64) -> bool {
		let primed = self.avc_ctx.is_some() || self.hevc_ctx.is_some();
		!primed && self.bootstrapped.replace(revision) != Some(revision)
	}

	/// Commit staged HEVC parameter sets after the caller accepts this access unit.
	pub fn commit(&mut self) {
		if let Some(ctx) = self.hevc_update.take() {
			self.hevc_ctx = ctx;
		}
	}

	fn stamp(&mut self, explicit: Option<Timestamp>, poc: i64, rate: Option<Rate>, reset: bool) -> Result<Timestamp> {
		if reset {
			self.anchor = None;
		}
		let Some(rate) = rate else {
			self.anchor = None;
			return explicit.ok_or_else(|| {
				malformed!("TS video access unit has no timestamp or signalled proportional POC clock")
			});
		};
		if let Some(pts) = explicit {
			self.anchor = Some(Anchor { poc, pts, rate });
			return Ok(pts);
		}
		let anchor = self
			.anchor
			.filter(|anchor| anchor.rate == rate)
			.ok_or_else(|| malformed!("TS video access unit has no timestamp anchor for its POC clock"))?;
		// Always measure from the explicit anchor, retaining fractional ticks rather
		// than accumulating the rounding error of a frame-by-frame increment.
		let (value, scale) = anchor.pts.parts();
		let scale = i128::from(scale);
		let denominator = scale
			.checked_mul(rate.denominator.into())
			.ok_or_else(|| malformed!("TS video timestamp overflow"))?;
		let delta = (i128::from(poc) - i128::from(anchor.poc))
			.checked_mul(i128::from(rate.numerator))
			.and_then(|n| n.checked_mul(scale));
		let micros = i128::from(value)
			.checked_mul(rate.denominator.into())
			.and_then(|n| n.checked_add(delta?))
			.and_then(|n| n.checked_mul(1_000_000))
			// Division truncates toward zero, so a negative time under a microsecond would read as 0.
			.filter(|n| *n >= 0)
			.and_then(|n| u64::try_from(n / denominator).ok())
			.ok_or_else(|| malformed!("TS video timestamp outside the media clock"))?;
		Ok(Timestamp::Micros(micros))
	}

	/// Time one AVC access unit, supplying retained parameter sets when bootstrap requests them.
	pub fn avc<'a>(&mut self, unit: &Unit, params: impl Iterator<Item = &'a Bytes>) -> Result<Timestamp> {
		let bootstrap: Vec<_> = match self.avc_ctx {
			None => params.cloned().collect(),
			Some(_) => Vec::new(),
		};
		// The assembly already bounds an access unit, so the parser needs no budget of its own.
		let mut ctx = self
			.avc_ctx
			.take()
			.unwrap_or_else(|| kodecs_h264::Parser::new(usize::MAX));
		let parsed = (|| {
			for bytes in bootstrap.into_iter().chain(nals(&unit.data).map_err(Failure::Picture)?) {
				// Only parameter sets and slice headers (whole slices or data partition A) bear on
				// timing; a damaged SEI or extension unit must not cost the access unit its clock.
				let kind = bytes.first().map(|byte| byte & 0x1f);
				if !matches!(kind, Some(1 | 2 | 5 | 7 | 8)) {
					continue;
				}
				let failure = if matches!(kind, Some(7 | 8)) {
					Failure::Sets
				} else {
					Failure::Picture
				};
				let header = kodecs_h264::Nalu::new(&bytes, usize::MAX)
					.map_err(|err| failure(err.to_string()))?
					.header;
				// Parameter sets are stored, and an updated SPS brings the PPSs naming it up to date.
				let kodecs_h264::Unit::Slice { header: hdr, sps, .. } =
					ctx.parse(&bytes).map_err(|err| failure(err.to_string()))?
				else {
					continue;
				};
				let rate = sps
					.vui
					.as_ref()
					.and_then(|vui| vui.timing)
					.filter(|timing| self.temporal_poc && timing.fixed_frame_rate)
					.and_then(|timing| Rate::new(timing.num_units_in_tick.into(), timing.time_scale));
				let picture = AvcSlice {
					idr: header.type_ == kodecs_h264::NaluType::SliceIdr,
					reference: header.ref_idc != 0,
					header: AvcHeader {
						frame_num: hdr.frame_num,
						pic_order_cnt_lsb: hdr.pic_order_cnt_lsb,
						field_pic: hdr.field_pic,
						bottom_field: hdr.bottom_field,
						delta_pic_order_cnt_bottom: hdr.delta_pic_order_cnt_bottom,
						delta_pic_order_cnt: hdr.delta_pic_order_cnt,
						mmco5: match &hdr.marking {
							Some(kodecs_h264::Marking::Adaptive(ops)) => ops.contains(&kodecs_h264::Mmco::ForgetAll),
							_ => false,
						},
					},
				};
				let sps = AvcSps {
					log2_max_frame_num: sps.log2_max_frame_num,
					pic_order_cnt: sps.pic_order_cnt.clone(),
				};
				let (poc, mmco5) = self.avc.compute(&picture, &sps).map_err(Failure::Picture)?;
				return Ok((poc, rate, picture.idr, mmco5));
			}
			Err(Failure::Picture("missing AVC picture".to_owned()))
		})();
		let (poc, rate, reset, mmco5) = match parsed {
			Ok(parsed) => {
				self.avc_ctx = Some(ctx);
				parsed
			}
			Err(failure) => {
				self.reset();
				if let Failure::Picture(_) = failure {
					self.avc_ctx = Some(ctx);
				}
				return unit
					.pts
					.ok_or_else(|| malformed!("TS video timestamp cannot be derived: {failure}"));
			}
		};
		let pts = self.stamp(unit.pts, poc, rate, reset)?;
		// MMCO 5 renumbers the current picture to zero for subsequent POC
		// derivation. Its presentation time is still the one just calculated.
		if mmco5 {
			self.anchor = rate.map(|rate| Anchor { poc: 0, pts, rate });
		}
		Ok(pts)
	}

	/// Time one HEVC access unit and stage parameter sets until [`Self::commit`].
	pub fn hevc<'a>(&mut self, unit: &Unit, params: impl Iterator<Item = &'a Bytes>) -> Result<Timestamp> {
		// The assembly already bounds an access unit, so the parser needs no budget of its own.
		let mut ctx = self
			.hevc_ctx
			.clone()
			.unwrap_or_else(|| Arc::new(kodecs_h265::Parser::new(usize::MAX)));
		let parsed = (|| {
			let bootstrap: Vec<_> = if self.hevc_ctx.is_none() {
				params.cloned().collect()
			} else {
				Vec::new()
			};
			for bytes in bootstrap.into_iter().chain(nals(&unit.data).map_err(Failure::Picture)?) {
				// Only parameter sets and slices bear on timing; a damaged SEI or metadata unit must
				// not cost the access unit its clock.
				let kind = kodecs_h265::NaluType::new(bytes.first().map_or(0, |byte| byte >> 1 & 0x3f));
				if !kind.is_vcl() && kind != kodecs_h265::NaluType::Sps && kind != kodecs_h265::NaluType::Pps {
					continue;
				}
				let failure = if kind.is_vcl() { Failure::Picture } else { Failure::Sets };
				let nal = kodecs_h265::Nalu::new(&bytes, usize::MAX).map_err(|err| failure(err.to_string()))?;
				let header = nal.header;
				match header.type_ {
					// Pictures are timed by their base layer, whose slices only reference its own sets.
					kodecs_h265::NaluType::Sps | kodecs_h265::NaluType::Pps if header.nuh_layer_id > 0 => {}
					kodecs_h265::NaluType::Sps => {
						Arc::make_mut(&mut ctx)
							.parse_sps(&nal)
							.map_err(|err| Failure::Sets(err.to_string()))?;
					}
					kodecs_h265::NaluType::Pps => {
						// A refused PPS whose id reads drops that id from the parser, so only slices
						// naming it lose their clock; one without a readable id could leave any set stale.
						if let Err(err) = Arc::make_mut(&mut ctx).parse_pps(&nal) {
							kodecs_h265::Pps::peek_id(nal.payload()).map_err(|_| Failure::Sets(err.to_string()))?;
						}
					}
					kind if kind.is_vcl() => {
						if header.nuh_layer_id > 0 {
							return Err(Failure::Picture("multilayer HEVC timing is unsupported".to_owned()));
						}
						let (lsb, width, rate) =
							hevc_picture(Arc::make_mut(&mut ctx), nal).map_err(Failure::Picture)?;
						let reset = kind.is_idr() || kind.is_bla() || (kind.is_cra() && self.hevc.is_none());
						let max = 1i64 << width;
						let prev = self.hevc.unwrap_or_default();
						let msb = if reset {
							Some(0)
						} else if lsb < prev.lsb && prev.lsb - lsb >= max / 2 {
							prev.msb.checked_add(max)
						} else if lsb > prev.lsb && lsb - prev.lsb > max / 2 {
							prev.msb.checked_sub(max)
						} else {
							Some(prev.msb)
						}
						.ok_or_else(|| Failure::Picture("HEVC POC overflow".to_owned()))?;
						let poc = msb
							.checked_add(lsb)
							.ok_or_else(|| Failure::Picture("HEVC POC overflow".to_owned()))?;
						// 8.3.1: prevTid0Pic is the last TemporalId 0 picture that is no RASL, RADL, or
						// sub-layer non-reference picture.
						if header.nuh_temporal_id() == 0 && !kind.is_rasl() && !kind.is_radl() && !kind.is_slnr() {
							self.hevc = Some(HevcPoc { msb, lsb });
						}
						return Ok((poc, rate, reset));
					}
					_ => {}
				}
			}
			Err(Failure::Picture("missing HEVC picture".to_owned()))
		})();
		match parsed {
			Ok((poc, rate, reset)) => {
				self.hevc_update = Some(Some(ctx));
				self.stamp(unit.pts, poc, rate, reset)
			}
			Err(failure) => {
				self.reset();
				self.hevc_update = Some(match failure {
					Failure::Picture(_) => Some(ctx),
					Failure::Sets(_) => None,
				});
				unit.pts
					.ok_or_else(|| malformed!("TS video timestamp cannot be derived: {failure}"))
			}
		}
	}
}

/// Why an access unit's timing failed to parse, which decides whether the parser survives it.
enum Failure {
	/// A parameter set was refused in a way that could leave the parser's sets stale.
	Sets(String),
	/// The picture was refused, leaving the parser's sets intact: kodecs drops only the PPS a
	/// slice names when that PPS no longer parses.
	Picture(String),
}

impl std::fmt::Display for Failure {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Sets(err) | Self::Picture(err) => f.write_str(err),
		}
	}
}

/// The POC LSB, its width, and any proportional clock of the picture whose first slice segment
/// `nal` is. A slice brings the PPS it names up to date with a changed SPS.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "the VUI clock fields are widened before forming the period"
)]
fn hevc_picture(ctx: &mut kodecs_h265::Parser, nal: kodecs_h265::Nalu) -> Result<(i64, u32, Option<Rate>), String> {
	let hdr = ctx.parse_slice_header(nal).map_err(|err| err.to_string())?.header;
	// Only an access unit's first slice segment times it; a later or dependent one carries
	// no POC of its own.
	if !hdr.first_slice_segment_in_pic_flag {
		return Err("missing first independent HEVC slice".to_owned());
	}
	let pps = ctx.get_pps(hdr.pic_parameter_set_id).ok_or("missing HEVC PPS")?;
	let sps = &pps.sps;
	let vui = &sps.vui_parameters;
	let rate = (sps.vui_parameters_present_flag && vui.timing_info_present_flag && vui.poc_proportional_to_timing_flag)
		.then(|| {
			Rate::new(
				u64::from(vui.num_units_in_tick) * (u64::from(vui.num_ticks_poc_diff_one_minus1) + 1),
				vui.time_scale,
			)
		})
		.flatten();
	let width = u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4;
	Ok((i64::from(hdr.pic_order_cnt_lsb), width, rate))
}

fn nals(mut data: &[u8]) -> Result<Vec<Bytes>, String> {
	let mut nals = Vec::new();
	while let Some(nal) = kodecs_h264::split_annex_b(&mut data, usize::MAX).map_err(|err| err.to_string())? {
		nals.push(Bytes::copy_from_slice(nal));
	}
	Ok(nals)
}

#[derive(Default)]
struct AvcPoc {
	frame_num: i64,
	frame_offset: i64,
	ref_msb: i64,
	ref_lsb: i64,
	ref_top: i64,
	ref_mmco5: bool,
	mmco5: bool,
}

impl AvcPoc {
	/// The picture order count of a frame or field (8.2.1).
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "cycle offsets are indexed modulo a nonempty cycle and parsed AVC field widths bound the POC deltas"
	)]
	fn compute(&mut self, slice: &AvcSlice, sps: &AvcSps) -> Result<(i64, bool), String> {
		let hdr = &slice.header;
		let idr = slice.idr;
		let reference = slice.reference;
		let frame = i64::from(hdr.frame_num);
		let offset = if idr || self.mmco5 {
			0
		} else if frame < self.frame_num {
			self.frame_offset
				.checked_add(1 << sps.log2_max_frame_num)
				.ok_or("AVC frame number overflow")?
		} else {
			self.frame_offset
		};
		let (top, bottom, msb) = match &sps.pic_order_cnt {
			kodecs_h264::PicOrderCnt::Lsb { log2_max_lsb } => {
				let (prev_msb, prev_lsb) = if idr {
					(0, 0)
				} else if self.ref_mmco5 {
					(0, self.ref_top)
				} else {
					(self.ref_msb, self.ref_lsb)
				};
				let lsb = i64::from(hdr.pic_order_cnt_lsb);
				let max = 1 << *log2_max_lsb;
				let msb = if lsb < prev_lsb && prev_lsb - lsb >= max / 2 {
					prev_msb.checked_add(max)
				} else if lsb > prev_lsb && lsb - prev_lsb > max / 2 {
					prev_msb.checked_sub(max)
				} else {
					Some(prev_msb)
				}
				.ok_or("AVC POC overflow")?;
				let top = msb.checked_add(lsb).ok_or("AVC POC overflow")?;
				let bottom = top
					.checked_add(i64::from(hdr.delta_pic_order_cnt_bottom))
					.ok_or("AVC POC overflow")?;
				(top, bottom, msb)
			}
			kodecs_h264::PicOrderCnt::Decode => {
				let abs = offset.checked_add(frame).ok_or("AVC POC overflow")?;
				let top = if idr {
					0
				} else {
					abs.checked_mul(2)
						.and_then(|n| n.checked_sub(i64::from(!reference)))
						.ok_or("AVC POC overflow")?
				};
				(top, top, 0)
			}
			kodecs_h264::PicOrderCnt::Cycle {
				offset_for_non_ref_pic,
				offset_for_top_to_bottom_field,
				offset_for_ref_frame: offsets,
				..
			} => {
				let mut abs = offset.checked_add(frame).ok_or("AVC POC overflow")?;
				let cycle = offsets.len() as i64;
				if cycle == 0 {
					abs = 0;
				}
				if !reference && abs > 0 {
					abs -= 1;
				}
				let mut expected = 0i64;
				if abs > 0 {
					let sum: i64 = offsets.iter().map(|&n| i64::from(n)).sum();
					expected = ((abs - 1) / cycle).checked_mul(sum).ok_or("AVC POC overflow")?;
					for &n in &offsets[..=((abs - 1) % cycle) as usize] {
						expected = expected.checked_add(n.into()).ok_or("AVC POC overflow")?;
					}
				}
				if !reference {
					expected = expected
						.checked_add((*offset_for_non_ref_pic).into())
						.ok_or("AVC POC overflow")?;
				}
				let top = expected
					.checked_add(i64::from(hdr.delta_pic_order_cnt[0]))
					.ok_or("AVC POC overflow")?;
				let bottom = top
					.checked_add((*offset_for_top_to_bottom_field).into())
					.and_then(|n| n.checked_add(hdr.delta_pic_order_cnt[1].into()))
					.ok_or("AVC POC overflow")?;
				(top, bottom, 0)
			}
		};
		// A field omits the bottom deltas, which parse as 0, so the frame formulas give each field's
		// count, and after MMCO 5 a field's `ref_top` is 0 as 8.2.1.1 sets for a bottom one.
		let poc = match (hdr.field_pic, hdr.bottom_field) {
			(false, _) => top.min(bottom),
			(true, false) => top,
			(true, true) => bottom,
		};
		let mmco5 = hdr.mmco5;
		self.frame_num = if mmco5 { 0 } else { frame };
		self.frame_offset = if mmco5 { 0 } else { offset };
		self.mmco5 = mmco5;
		if reference {
			self.ref_msb = msb;
			self.ref_lsb = hdr.pic_order_cnt_lsb.into();
			self.ref_top = top - if mmco5 { poc } else { 0 };
			self.ref_mmco5 = mmco5;
		}
		Ok((poc, mmco5))
	}
}

#[derive(Clone, Copy, Default)]
struct HevcPoc {
	msb: i64,
	lsb: i64,
}

#[derive(Default)]
struct AvcSlice {
	header: AvcHeader,
	idr: bool,
	reference: bool,
}
#[derive(Default)]
struct AvcHeader {
	frame_num: u32,
	pic_order_cnt_lsb: u32,
	field_pic: bool,
	bottom_field: bool,
	delta_pic_order_cnt_bottom: i32,
	delta_pic_order_cnt: [i32; 2],
	mmco5: bool,
}
struct AvcSps {
	log2_max_frame_num: u8,
	pic_order_cnt: kodecs_h264::PicOrderCnt,
}

#[cfg(test)]
mod test;
