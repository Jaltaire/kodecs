//! Every bounded picture sequence replayed through the real [`Dpb`] the way `decode/h265.rs`
//! drives it, checked with `klaw::history`.

use std::cell::RefCell;
use std::rc::Rc;

use klaw::{Disabled, History};
use kodecs_h265::Sps;

use super::Dpb;
use crate::codec::h265::picture::{PictureData, Reference};

/// Picture buffers, `sps_max_dec_pic_buffering_minus1 + 1`.
const MAX_NUM_PICS: usize = 3;
/// `sps_max_num_reorder_pics`. A sequence reordering further does not conform.
const MAX_NUM_REORDER: u8 = 2;
/// The order counts a non-IRAP picture takes, each at most once per sequence.
const POCS: [i32; 4] = [2, 4, 6, 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// An IRAP picture with NoRaslOutputFlag at order count 0, such as an IDR or a CRA after an
	/// end of sequence, emptying the DPB by discarding it (`no_output_of_prior_pics_flag`) or by
	/// draining it.
	Irap { discard: bool },
	/// A trailing picture at order count `poc` whose reference picture set keeps `rps`.
	Picture { poc: i32, rps: Rps },
	/// The end of the stream: `decode/h265.rs`'s `drain`, then `clear`.
	Drain,
}

/// The references a picture's RPS keeps, newest first in decoding order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rps {
	None,
	/// The newest reference, short-term.
	Newest,
	/// The two newest, short-term.
	Two,
	/// The two newest, the older of them long-term.
	TwoLong,
}

impl Rps {
	/// How many references it keeps.
	fn len(self) -> usize {
		match self {
			Self::None => 0,
			Self::Newest => 1,
			Self::Two | Self::TwoLong => 2,
		}
	}
}

/// A decoded picture.
struct Decoded {
	poc: i32,
	/// The sequence it belongs to, counting IRAPs and drains.
	sequence: usize,
	/// Dropped by `no_output_of_prior_pics_flag`, so never output.
	discarded: bool,
	/// The references its RPS kept.
	refs: Vec<u8>,
}

struct Observation {
	dpb: Dpb<u8>,
	/// Each picture's handle is its index.
	decoded: Vec<Decoded>,
	output: Vec<u8>,
	/// A bump loop stopped with output still overdue, or `output_overdue` disagreed with the
	/// count of pictures waiting for output.
	overdue: bool,
	/// A drain left a picture waiting for output.
	drain_left_waiting: bool,
	/// A full reset left a picture in the DPB.
	reset_left_entries: bool,
	/// The DPB was full and bumped before a picture.
	bumped_full: bool,
	/// A long-term reference stopped being one as another became one.
	long_term_replaced: bool,
	/// A drain output something.
	drained: bool,
	/// The DPB refused to store a picture.
	store_refused: bool,
}

struct Driver<'a> {
	sps: &'a Sps,
	obs: Observation,
	sequence: usize,
}

impl Driver<'_> {
	/// Checks `output_overdue` against the number of pictures waiting for output, which with no
	/// latency limit is all that makes output overdue, and once bumping has `settled`, that none is.
	fn check_overdue(&mut self, settled: bool) {
		let dpb = &self.obs.dpb;
		let waiting = dpb.pictures().filter(|pic| pic.needed_for_output).count();
		let overdue = dpb.output_overdue(self.sps);
		self.obs.overdue |= overdue != (waiting > usize::from(MAX_NUM_REORDER)) || (settled && overdue);
	}

	/// Empties the DPB: `decode/h265.rs`'s `drain`, then `clear`, or `clear` alone to discard it.
	fn reset(&mut self, discard: bool) {
		let dpb = &mut self.obs.dpb;
		if discard {
			for entry in dpb.entries() {
				if entry.0.borrow().needed_for_output {
					self.obs.decoded[usize::from(entry.1)].discarded = true;
				}
			}
		} else {
			let drained = dpb.drain();
			self.obs.drain_left_waiting |= dpb.pictures().any(|pic| pic.needed_for_output);
			self.obs.drained |= !drained.is_empty();
			self.obs.output.extend(drained.into_iter().map(|entry| entry.1));
		}
		dpb.clear();
		self.obs.reset_left_entries |= !dpb.entries().is_empty();
		self.sequence += 1;
	}

	/// Applies `rps` as `derive_rps` does: marks the kept references, long-term first, then
	/// unmarks every other.
	fn apply_rps(&mut self, rps: Rps) -> Result<(), Disabled> {
		let dpb = &self.obs.dpb;
		let refs: Vec<i32> = dpb
			.pictures()
			.filter(|pic| pic.is_ref())
			.map(|pic| pic.pic_order_cnt_val)
			.collect();
		if refs.len() < rps.len() {
			return Err(Disabled);
		}
		let newest = refs.iter().rev().copied();
		let (long_term, short_term): (Vec<i32>, Vec<i32>) = match rps {
			Rps::TwoLong => (newest.clone().skip(1).take(1).collect(), newest.take(1).collect()),
			_ => (Vec::new(), newest.take(rps.len()).collect()),
		};
		let was_long_term: Vec<u8> = dpb
			.entries()
			.iter()
			.filter(|entry| *entry.0.borrow().reference() == Reference::LongTerm)
			.map(|entry| entry.1)
			.collect();

		let mut kept: Vec<_> = long_term.iter().filter_map(|&poc| dpb.find_ref_by_poc(poc)).collect();
		for entry in &kept {
			entry.0.borrow_mut().set_reference(Reference::LongTerm);
		}
		kept.extend(short_term.iter().filter_map(|&poc| dpb.find_short_term_ref_by_poc(poc)));
		for entry in dpb.entries() {
			if !kept.iter().any(|kept| Rc::ptr_eq(&kept.0, &entry.0)) {
				entry.0.borrow_mut().set_reference(Reference::None);
			}
		}

		let is_long_term = |handle: u8| {
			dpb.entries()
				.iter()
				.any(|entry| entry.1 == handle && *entry.0.borrow().reference() == Reference::LongTerm)
		};
		self.obs.long_term_replaced |=
			was_long_term.iter().any(|&handle| !is_long_term(handle)) && kept.iter().any(|entry| is_long_term(entry.1));
		Ok(())
	}

	/// Decodes a picture: `decode/h265.rs`'s `derive_rps`, `update_dpb_before_decoding`, and
	/// `finish_picture`.
	fn picture(&mut self, event: Event) -> Result<(), Disabled> {
		let handle = u8::try_from(self.obs.decoded.len()).expect("a short history");
		let mut pic = PictureData::default();
		pic.pic_output_flag = true;
		match event {
			Event::Irap { discard } => {
				pic.no_rasl_output_flag = true;
				pic.no_output_of_prior_pics_flag = discard;
				self.obs.dpb.mark_all_as_unused_for_ref();
				self.reset(discard);
			}
			Event::Picture { poc, rps } => {
				pic.pic_order_cnt_val = poc;
				self.apply_rps(rps)?;
				let dpb = &mut self.obs.dpb;
				dpb.remove_unused();
				let full = dpb.entries().len() >= MAX_NUM_PICS;
				while dpb.needs_bumping(self.sps) {
					let Some(entry) = dpb.bump(false) else {
						break;
					};
					self.obs.bumped_full |= full;
					self.obs.output.push(entry.1);
				}
			}
			Event::Drain => unreachable!("not a picture"),
		}

		let poc = pic.pic_order_cnt_val;
		let dpb = &mut self.obs.dpb;
		let refs = dpb
			.entries()
			.iter()
			.filter(|entry| entry.0.borrow().is_ref())
			.map(|entry| entry.1)
			.collect();
		self.obs.store_refused |= dpb.store_picture(Rc::new(RefCell::new(pic)), handle).is_err();
		self.check_overdue(false);
		let dpb = &mut self.obs.dpb;
		while dpb.needs_additional_bumping(self.sps) {
			let Some(entry) = dpb.bump(false) else {
				break;
			};
			self.obs.output.push(entry.1);
		}
		self.check_overdue(true);
		self.obs.decoded.push(Decoded {
			poc,
			sequence: self.sequence,
			discarded: false,
			refs,
		});
		Ok(())
	}
}

/// The search, over an SPS with `MAX_NUM_PICS` and `MAX_NUM_REORDER`.
struct Model {
	sps: Sps,
}

impl History for Model {
	type Event = Event;
	type Observation = Observation;

	fn events(&self, history: &[Event], out: &mut Vec<Event>) {
		out.extend([false, true].map(|discard| Event::Irap { discard }));
		// A stream starts, and starts over after a drain, at an IRAP picture.
		if history.last().is_none_or(|event| *event == Event::Drain) {
			return;
		}

		let used: Vec<i32> = history
			.iter()
			.rev()
			.map_while(|event| match event {
				Event::Picture { poc, .. } => Some(*poc),
				_ => None,
			})
			.collect();
		for poc in POCS.into_iter().filter(|poc| !used.contains(poc)) {
			for rps in [Rps::None, Rps::Newest, Rps::Two, Rps::TwoLong] {
				out.push(Event::Picture { poc, rps });
			}
		}
		out.push(Event::Drain);
	}

	fn replay(&self, history: &[Event]) -> Result<Observation, Disabled> {
		let mut dpb = Dpb::default();
		dpb.set_max_num_pics(MAX_NUM_PICS);
		let mut driver = Driver {
			sps: &self.sps,
			obs: Observation {
				dpb,
				decoded: Vec::new(),
				output: Vec::new(),
				overdue: false,
				drain_left_waiting: false,
				reset_left_entries: false,
				bumped_full: false,
				long_term_replaced: false,
				drained: false,
				store_refused: false,
			},
			sequence: 0,
		};
		for &event in history {
			match event {
				Event::Drain => driver.reset(false),
				picture => driver.picture(picture)?,
			}
		}
		Ok(driver.obs)
	}

	fn invariant(&self, obs: &Observation) -> Result<(), &'static str> {
		let dpb = &obs.dpb;
		if dpb.entries().len() > MAX_NUM_PICS {
			return Err("WithinDpbSize");
		}
		if obs.overdue {
			return Err("OverdueConsistent");
		}
		if obs.drain_left_waiting {
			return Err("DrainOutputsAll");
		}
		if obs.reset_left_entries {
			return Err("ResetEmpties");
		}
		if obs.store_refused {
			return Err("StoreFits");
		}

		// Each handle leaves exactly once, by output, discard, or refusal, or still waits.
		for (handle, decoded) in (0..).zip(&obs.decoded) {
			let outputs = obs.output.iter().filter(|&&out| out == handle).count();
			let waiting = dpb
				.entries()
				.iter()
				.filter(|entry| entry.1 == handle && entry.0.borrow().needed_for_output)
				.count();
			if outputs + waiting + usize::from(decoded.discarded) != 1 {
				return Err("EachHandleOnce");
			}
		}
		for (i, entry) in dpb.entries().iter().enumerate() {
			if dpb.entries()[..i].iter().any(|other| other.1 == entry.1) {
				return Err("UniqueHandle");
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

/// Whether `sequence` reorders no further than `sps_max_num_reorder_pics`, and fits the DPB:
/// before each picture, at most `sps_max_dec_pic_buffering_minus1` earlier ones are references
/// or must still wait for output, for a later one of lower order count.
fn conforming(decoded: &[Decoded], sequence: usize) -> bool {
	let pics: Vec<(u8, &Decoded)> = (0..).zip(decoded).filter(|(_, d)| d.sequence == sequence).collect();
	pics.iter().enumerate().all(|(i, (_, pic))| {
		let earlier = &pics[..i];
		let reordered = earlier.iter().filter(|(_, e)| e.poc > pic.poc).count();
		let next_poc = pics[i..].iter().map(|(_, later)| later.poc).min().unwrap_or(pic.poc);
		let held = earlier
			.iter()
			.filter(|(handle, e)| pic.refs.contains(handle) || e.poc > next_poc)
			.count();
		reordered <= usize::from(MAX_NUM_REORDER) && held < MAX_NUM_PICS
	})
}

#[test]
#[cfg_attr(miri, ignore = "replays hundreds of thousands of histories through safe code")]
fn history() {
	let mut sps = Sps::default();
	sps.max_dec_pic_buffering_minus1[0] = (MAX_NUM_PICS - 1) as u8;
	sps.max_num_reorder_pics[0] = MAX_NUM_REORDER;
	if let Err(err) = klaw::history(Model { sps }, 6)
		.cover("bumped_full", |_, obs| obs.bumped_full)
		.cover("long_term_replaced", |_, obs| obs.long_term_replaced)
		.cover("drained", |_, obs| obs.drained)
		.check()
	{
		panic!("{err}");
	}
}
