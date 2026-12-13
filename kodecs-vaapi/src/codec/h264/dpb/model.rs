//! Every bounded picture sequence replayed through the real [`Dpb`] the way `decode.rs`
//! drives it, checked with `klaw::history`.

use klaw::{Disabled, History};

use kodecs_h264::Sps;

use super::Dpb;
use crate::codec::h264::picture::{PictureData, Reference};

/// Frame buffers, one more than the references sliding-window marking keeps.
const MAX_NUM_PICS: usize = 3;
/// `max_num_ref_frames`.
const MAX_NUM_REF_FRAMES: u8 = 2;
/// The reorder limit the SPS declares. A sequence reordering further understates it.
const DECLARED_REORDER: usize = 1;
/// `MaxFrameNum`.
const MAX_FRAME_NUM: u32 = 16;
/// The order counts a non-IDR frame takes, each at most once per sequence.
const POCS: [i32; 4] = [2, 4, 6, 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// An IDR frame at order count 0, after discarding the DPB (`no_output_of_prior_pics_flag`)
	/// or draining it, marked long-term (`long_term_reference_flag`) or short-term.
	Idr { discard: bool, long_term: bool },
	/// A non-IDR frame at order count `poc`, marked by `marking`.
	Frame { poc: i32, marking: Marking },
	/// The end of the stream, or a reset.
	Drain,
}

/// How a non-IDR frame marks the DPB's references (8.2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marking {
	/// Not a reference (`nal_ref_idc` 0).
	NonRef,
	/// A short-term reference marked by the sliding window.
	Sliding,
	/// MMCO 1: unmarks the short-term reference one picture number back.
	ForgetShort,
	/// MMCO 2: unmarks long-term picture number 0.
	ForgetLong,
	/// MMCO 3: makes the short-term reference one picture number back long-term index 0.
	ShortToLong,
	/// MMCO 4: unmarks every long-term reference.
	NoLong,
	/// MMCO 5: unmarks every reference and starts the order counts over.
	ForgetAll,
	/// MMCO 6: makes the frame itself long-term index 0.
	CurrentToLong,
}

/// Which events a search offers.
struct Model {
	/// An SPS with `MAX_NUM_REF_FRAMES`, for sliding-window marking.
	sps: Sps,
	/// The IDR frames, as `(discard, long_term)`.
	idrs: &'static [(bool, bool)],
	markings: &'static [Marking],
	/// Offer every unused order count, so frames reorder, or only the next one up.
	reorder: bool,
}

/// What became of a decoded frame's handle besides output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
	/// Output, or still in the DPB waiting to be.
	Live,
	/// Dropped from the DPB by an IDR's `no_output_of_prior_pics_flag`.
	Discarded,
	/// Refused by its marking or by a full DPB, so never stored.
	Refused,
}

/// A decoded frame.
struct Decoded {
	/// Its order count once marked, which MMCO 5 sets to 0.
	poc: i32,
	/// The sequence it belongs to, counting IDRs, MMCO 5 frames, and drains.
	sequence: usize,
	fate: Fate,
}

struct Observation {
	dpb: Dpb<u8>,
	/// Each frame's handle is its index.
	decoded: Vec<Decoded>,
	output: Vec<u8>,
	/// A frame decoded behind the last output, while the reorder limit had room to grow,
	/// left `reorder_shortfall` where it was.
	late_unnoticed: bool,
	/// A frame was stored or output with every frame buffer full and something bumped out first.
	bumped_full: bool,
	/// MMCO 3 or 6 took long-term index 0 from another frame.
	long_term_replaced: bool,
	/// A drain output something.
	drained: bool,
	/// The DPB refused a frame, which only one whose marking left too many references hits.
	store_refused: bool,
}

/// The decoder's state around the DPB.
struct Driver<'a> {
	sps: &'a Sps,
	obs: Observation,
	/// `PrevRefFrameNum`.
	prev_ref_frame_num: u32,
	sequence: usize,
}

impl Driver<'_> {
	fn drain(&mut self) {
		let drained = self.obs.dpb.drain();
		self.obs.drained |= !drained.is_empty();
		self.obs.output.extend(drained.into_iter().flatten());
	}

	/// Decodes a frame: `decode.rs`'s `init_current_pic`, `reference_pic_marking`, and
	/// `finish_picture`.
	fn frame(&mut self, event: Event) {
		let handle = u8::try_from(self.obs.decoded.len()).expect("a short history");
		let mut pic = PictureData::default();
		let marking = match event {
			Event::Idr { discard, long_term } => {
				if discard {
					for entry in &self.obs.dpb.entries {
						if let Some(dropped) = entry.decoded_frame {
							self.obs.decoded[usize::from(dropped)].fate = Fate::Discarded;
						}
					}
					self.obs.dpb.clear();
				} else {
					self.drain();
				}
				self.sequence += 1;
				self.prev_ref_frame_num = 0;
				pic.idr = true;
				pic.set_reference(if long_term {
					Reference::LongTerm
				} else {
					Reference::ShortTerm
				});
				None
			}
			Event::Frame { poc, marking } => {
				pic.frame_num = (self.prev_ref_frame_num + 1) % MAX_FRAME_NUM;
				pic.pic_num = pic.frame_num as i32;
				(pic.top_field_order_cnt, pic.bottom_field_order_cnt, pic.pic_order_cnt) = (poc, poc, poc);
				if marking != Marking::NonRef {
					pic.nal_ref_idc = 1;
					pic.set_reference(Reference::ShortTerm);
				}
				Some(marking)
			}
			Event::Drain => unreachable!("not a frame"),
		};
		self.obs.dpb.update_pic_nums(pic.frame_num, MAX_FRAME_NUM);

		let marked = match marking {
			// 8.2.5.1: an IDR leaves itself the only reference.
			None => {
				self.obs.dpb.mark_all_as_unused_for_ref();
				true
			}
			Some(marking) => self.mark(&mut pic, marking),
		};
		if pic.is_ref() && marked {
			self.prev_ref_frame_num = pic.frame_num;
		}
		if pic.has_mmco_5 {
			self.drain();
			self.sequence += 1;
		}

		let poc = pic.pic_order_cnt;
		let stored = marked && self.finish(pic, handle);
		self.obs.decoded.push(Decoded {
			poc,
			sequence: self.sequence,
			fate: if stored { Fate::Live } else { Fate::Refused },
		});
	}

	/// Runs a non-IDR frame's reference marking, returning false when the stream's marking is
	/// invalid and the decoder refuses the frame.
	fn mark(&mut self, pic: &mut PictureData, marking: Marking) -> bool {
		let dpb = &mut self.obs.dpb;
		let long_term_0 = |dpb: &Dpb<u8>| {
			dpb.long_term_refs_iter()
				.find(|entry| entry.pic.long_term_frame_idx == 0)
				.and_then(|entry| entry.reference)
		};
		let before = long_term_0(dpb);
		let result = match marking {
			Marking::NonRef => Ok(()),
			Marking::Sliding => {
				dpb.sliding_window_marking(self.sps);
				Ok(())
			}
			Marking::ForgetShort => dpb.mmco_op_1(pic, 0),
			Marking::ForgetLong => dpb.mmco_op_2(0),
			Marking::ShortToLong => dpb.mmco_op_3(pic, 0, 0),
			Marking::NoLong => {
				dpb.mmco_op_4(0);
				Ok(())
			}
			Marking::ForgetAll => {
				dpb.mmco_op_5(pic);
				Ok(())
			}
			Marking::CurrentToLong => {
				dpb.mmco_op_6(pic, 0);
				Ok(())
			}
		};
		if before.is_some() && matches!(marking, Marking::ShortToLong | Marking::CurrentToLong) && result.is_ok() {
			self.obs.long_term_replaced |= long_term_0(dpb) != before;
		}
		result.is_ok()
	}

	/// Stores or outputs `pic`, returning false when the DPB refuses it.
	fn finish(&mut self, pic: PictureData, handle: u8) -> bool {
		let dpb = &mut self.obs.dpb;
		let poc = pic.pic_order_cnt;
		let late = dpb.last_output_poc.is_some_and(|last| poc < last) && dpb.reorder_limit() < MAX_NUM_PICS;
		let shortfall = dpb.reorder_shortfall;
		let full = !dpb.has_empty_frame_buffer();

		let mut output = Vec::new();
		let stored = dpb.finish_picture(pic, handle, &mut output);
		self.obs.late_unnoticed |= late && dpb.reorder_shortfall != shortfall + 1;
		self.obs.bumped_full |= full && output.iter().any(|&out| out != handle);
		self.obs.output.extend(output);
		self.obs.store_refused |= stored.is_err();
		stored.is_ok()
	}
}

impl Model {
	fn new(idrs: &'static [(bool, bool)], markings: &'static [Marking], reorder: bool) -> Self {
		let mut sps = kodecs_h264::SpsBuilder::new(kodecs_h264::Profile::Main, kodecs_h264::Level::L3)
			.resolution(320, 240)
			.build()
			.expect("a valid SPS");
		sps.max_num_ref_frames = MAX_NUM_REF_FRAMES;
		Self {
			sps,
			idrs,
			markings,
			reorder,
		}
	}

	/// The order counts the sequence at the end of `history` has used.
	fn used(history: &[Event]) -> Vec<i32> {
		history
			.iter()
			.rev()
			.take_while(|event| {
				!matches!(
					event,
					Event::Idr { .. }
						| Event::Drain | Event::Frame {
						marking: Marking::ForgetAll,
						..
					}
				)
			})
			.filter_map(|event| match event {
				Event::Frame { poc, .. } => Some(*poc),
				_ => None,
			})
			.collect()
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Observation;

	fn events(&self, history: &[Event], out: &mut Vec<Event>) {
		out.extend(
			self.idrs
				.iter()
				.map(|&(discard, long_term)| Event::Idr { discard, long_term }),
		);
		// A stream starts, and starts over after a drain, at an IDR.
		if history.last().is_none_or(|event| *event == Event::Drain) {
			return;
		}

		let used = Self::used(history);
		let top = used.iter().copied().max().unwrap_or(0);
		let pocs = POCS
			.into_iter()
			.filter(|poc| !used.contains(poc) && (self.reorder || *poc > top))
			.take(if self.reorder { POCS.len() } else { 1 });
		for (i, poc) in pocs.enumerate() {
			// MMCO 5 sets the order count to 0 whatever it was.
			for &marking in self
				.markings
				.iter()
				.filter(|&&marking| i == 0 || marking != Marking::ForgetAll)
			{
				out.push(Event::Frame { poc, marking });
			}
		}
		out.push(Event::Drain);
	}

	fn replay(&self, history: &[Event]) -> Result<Observation, Disabled> {
		let mut dpb = Dpb::default();
		dpb.set_limits(MAX_NUM_PICS, DECLARED_REORDER);
		let mut driver = Driver {
			sps: &self.sps,
			obs: Observation {
				dpb,
				decoded: Vec::new(),
				output: Vec::new(),
				late_unnoticed: false,
				bumped_full: false,
				long_term_replaced: false,
				drained: false,
				store_refused: false,
			},
			prev_ref_frame_num: 0,
			sequence: 0,
		};
		for &event in history {
			match event {
				Event::Drain => {
					driver.drain();
					driver.sequence += 1;
				}
				frame => driver.frame(frame),
			}
		}
		Ok(driver.obs)
	}

	fn invariant(&self, obs: &Observation) -> Result<(), &'static str> {
		let dpb = &obs.dpb;
		if dpb.len() > MAX_NUM_PICS {
			return Err("WithinDpbSize");
		}
		// The shortfall grows only until the limit reaches the DPB size.
		if DECLARED_REORDER + dpb.reorder_shortfall > MAX_NUM_PICS || dpb.reorder_limit() > MAX_NUM_PICS {
			return Err("BoundedShortfall");
		}
		if obs.late_unnoticed {
			return Err("LateFrameRaisesLimit");
		}

		// Each handle leaves exactly once, by output, discard, or refusal, or still waits.
		for (handle, decoded) in (0..).zip(&obs.decoded) {
			let outputs = obs.output.iter().filter(|&&out| out == handle).count();
			let waiting = dpb
				.entries
				.iter()
				.filter(|entry| entry.decoded_frame == Some(handle))
				.count();
			let gone = usize::from(decoded.fate != Fate::Live);
			if outputs + waiting + gone != 1 {
				return Err("EachHandleOnce");
			}
		}
		for (i, entry) in dpb.entries.iter().enumerate() {
			if entry.needed_for_output != entry.decoded_frame.is_some() {
				return Err("WaitingHoldsHandle");
			}
			if entry.reference.is_none() || dpb.entries[..i].iter().any(|other| other.reference == entry.reference) {
				return Err("UniqueReference");
			}
		}

		// Within a sequence that reorders no further than it declares, output follows order counts.
		for pair in obs.output.windows(2) {
			let [a, b] = [pair[0], pair[1]].map(|handle| &obs.decoded[usize::from(handle)]);
			if a.sequence == b.sequence && conforming(&obs.decoded, a.sequence) && a.poc >= b.poc {
				return Err("OutputInOrder");
			}
		}
		Ok(())
	}

	fn quiet(&self, _: &Observation) -> Result<(), &'static str> {
		Ok(())
	}
}

/// Whether no frame of `sequence` follows more frames in output order than the SPS declares.
fn conforming(decoded: &[Decoded], sequence: usize) -> bool {
	let pocs: Vec<i32> = decoded
		.iter()
		.filter(|d| d.sequence == sequence && d.fate != Fate::Refused)
		.map(|d| d.poc)
		.collect();
	pocs.iter()
		.enumerate()
		.all(|(i, poc)| pocs[..i].iter().filter(|earlier| *earlier > poc).count() <= DECLARED_REORDER)
}

/// Frames reordering within and past the declared limit, sliding-window marked or not, across
/// draining and discarding IDRs and MMCO 5.
#[test]
#[cfg_attr(miri, ignore = "replays hundreds of thousands of histories through safe code")]
fn reordering() {
	let model = Model::new(
		&[(false, false), (true, false)],
		&[Marking::NonRef, Marking::Sliding, Marking::ForgetAll],
		true,
	);
	if let Err(err) = klaw::history(model, 6)
		.cover("bumped_full", |_, obs| obs.bumped_full)
		.cover("drained", |_, obs| obs.drained)
		.cover("limit_raised", |_, obs| obs.dpb.reorder_shortfall > 0)
		.check()
	{
		panic!("{err}");
	}
}

/// Every marking, valid or not, on frames in output order.
#[test]
#[cfg_attr(miri, ignore = "replays hundreds of thousands of histories through safe code")]
fn marking() {
	let model = Model::new(
		&[(false, false), (false, true), (true, false)],
		&[
			Marking::NonRef,
			Marking::Sliding,
			Marking::ForgetShort,
			Marking::ForgetLong,
			Marking::ShortToLong,
			Marking::NoLong,
			Marking::ForgetAll,
			Marking::CurrentToLong,
		],
		false,
	);
	if let Err(err) = klaw::history(model, 6)
		.cover("bumped_full", |_, obs| obs.bumped_full)
		.cover("long_term_replaced", |_, obs| obs.long_term_replaced)
		.cover("drained", |_, obs| obs.drained)
		.cover("mmco_refused", |_, obs| {
			obs.decoded.iter().any(|d| d.fate == Fate::Refused) && !obs.store_refused
		})
		.cover("store_refused", |_, obs| obs.store_refused)
		.check()
	{
		panic!("{err}");
	}
}
