//! The decoded picture buffer: reference marking (8.2.5), reference list construction (8.2.4),
//! and output in picture order (C.4), for frames.
//!
//! Every command a stream sends names pictures by number; one naming a picture the buffer
//! doesn't hold, or reordering to an index past the list, is an error rather than concealed.
//!
//! Verus proves the buffer never holds more than [`MAX_FRAMES`] frames, that every loop is
//! bounded by the buffer, the list, or the slice header's commands, and that every list entry
//! names a frame the buffer holds. Values the unverified decoder passes in are checked here.

use std::sync::Arc;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::picture::Picture;
use crate::syntax::{Error, Mmco, Modification, Sps};

/// The most frames the buffer holds: `max_dec_frame_buffering`, `MaxDpbFrames`, and
/// `max_num_ref_frames` are each at most 16 (A.3.1, E.2.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_FRAMES: usize = 16;

/// The longest reference picture list: `num_ref_idx_l0_active_minus1` is at most 31 (7.4.3).
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_LIST: usize = 32;

/// List 0 and list 1 of a B slice, as indices into the buffer's frames.
pub type Lists = (Vec<Option<usize>>, Vec<Option<usize>>);

/// A frame the buffer holds.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug)]
pub struct Frame {
	/// The samples, or `None` for a frame a gap in `frame_num` implies, which no slice may
	/// predict from (8.2.5.2).
	pub pic: Option<Arc<Picture>>,
	/// A number no other picture of the stream shares.
	pub id: u64,
	/// `FrameNum`.
	pub frame_num: u32,
	/// `LongTermFrameIdx`, once marked long-term.
	pub long_term: Option<u32>,
	/// Marked "used for reference", short- or long-term.
	pub reference: bool,
	/// Waiting for output.
	pub output: bool,
	/// `PicOrderCnt`.
	pub poc: i32,
}

/// One entry of a reference picture list: the picture and what prediction needs to know of it.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::allow(autoderive_clone_without_spec))]
#[derive(Debug, Clone)]
pub struct Ref {
	/// The samples.
	pub pic: Arc<Picture>,
	/// The frame's id, which the deblocking filter compares.
	pub id: u64,
	/// `PicOrderCnt`, for temporal direct and implicit weighted prediction.
	pub poc: i32,
	/// Marked "used for long-term reference".
	pub long_term: bool,
}

/// The decoded picture buffer.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug)]
pub struct Dpb {
	/// The frames held for reference or output, at most [`MAX_FRAMES`].
	frames: Vec<Frame>,
	/// `MaxLongTermFrameIdx`, `None` for "no long-term frame indices".
	max_long_term: Option<u32>,
	/// The `PicOrderCnt` of the last picture output since the buffer was last emptied by an IDR
	/// picture or `memory_management_control_operation` 5, which [`Dpb::flush`] and
	/// [`Dpb::clear`] cover. Every frame waiting follows it, as [`Dpb::store`] refuses the rest.
	last_output_poc: Option<i32>,
}

/// What marking needs to know about the current picture.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy)]
pub struct Current {
	/// `frame_num`.
	frame_num: u32,
	/// `MaxFrameNum`.
	max_frame_num: u32,
	/// `Max(max_num_ref_frames, 1)`.
	max_refs: usize,
}

#[cfg(verus_keep_ghost)]
verus! {

impl Dpb {
	/// The buffer's invariant, which every method keeps.
	pub closed spec fn wf(&self) -> bool {
		self.frames.len() <= MAX_FRAMES
	}

	/// The number of frames held.
	pub closed spec fn count(&self) -> nat {
		self.frames.len() as nat
	}
}

impl Current {
	/// What [`Current::new`] checks.
	pub closed spec fn wf(&self) -> bool {
		&&& self.frame_num < self.max_frame_num <= 65536
		&&& 1 <= self.max_refs <= MAX_FRAMES
	}
}

/// Every entry of `list` names one of `n` frames, or none.
pub open spec fn names(list: Seq<Option<usize>>, n: nat) -> bool {
	forall|k: int| 0 <= k < list.len() ==> (#[trigger] list[k] matches Some(i) ==> i < n)
}

/// Every entry of `list` is one of `n` frames.
pub open spec fn within(list: Seq<usize>, n: nat) -> bool {
	forall|k: int| 0 <= k < list.len() ==> #[trigger] list[k] < n
}

} // verus!

/// The decoded picture buffer's size in frames: `max_dec_frame_buffering` when the VUI gives it,
/// otherwise `MaxDpbFrames` (C.4.5.1, A.3.1), and never fewer than the references.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok(n) ==> 1 <= n <= MAX_FRAMES,))]
#[expect(clippy::collapsible_if, reason = "Verus parses no let chains")]
pub fn size(sps: &Sps) -> Result<usize, Error> {
	let mut size = sps.max_dpb_frames;
	if let Some(vui) = &sps.vui {
		if let Some(restriction) = &vui.restriction {
			size = restriction.max_dec_frame_buffering;
		}
	}
	if size < sps.max_num_ref_frames {
		size = sps.max_num_ref_frames;
	}
	if size < 1 {
		size = 1;
	}
	if size as usize > MAX_FRAMES {
		return Err(Error::Level);
	}
	Ok(size as usize)
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Current {
	/// The marking parameters of the picture numbered `frame_num` of `sps`.
	#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok(c) ==> c.wf(),))]
	pub fn new(sps: &Sps, frame_num: u32) -> Result<Self, Error> {
		let log2 = sps.log2_max_frame_num as u32;
		if log2 > 16 || sps.max_num_ref_frames as usize > MAX_FRAMES {
			return Err(Error::Level);
		}
		proof! {
			assert(1u32 << log2 <= 65536) by (bit_vector)
				requires
					log2 <= 16;
		}
		let max_frame_num = 1u32 << log2;
		if frame_num >= max_frame_num {
			return Err(Error::Range);
		}
		let max_refs = if sps.max_num_ref_frames == 0 {
			1
		} else {
			sps.max_num_ref_frames as usize
		};
		Ok(Current {
			frame_num,
			max_frame_num,
			max_refs,
		})
	}

	/// `MaxFrameNum`.
	pub fn max_frame_num(&self) -> u32 {
		self.max_frame_num
	}

	/// The same picture numbered `frame_num` instead, which must be below `MaxFrameNum`.
	#[cfg_attr(verus_keep_ghost, verus_spec(c =>
		requires
			self.wf(),
			frame_num < self.max_frame_num,
		ensures
			c.wf(),
			c.max_frame_num == self.max_frame_num,
	))]
	fn with_frame_num(&self, frame_num: u32) -> Self {
		Current {
			frame_num,
			max_frame_num: self.max_frame_num,
			max_refs: self.max_refs,
		}
	}

	/// `FrameNumWrap` of a short-term frame (8-27): its `FrameNum`, less `MaxFrameNum` when
	/// larger than the current picture's.
	fn wrap(&self, frame_num: u32) -> i64 {
		if frame_num > self.frame_num {
			frame_num as i64 - self.max_frame_num as i64
		} else {
			frame_num as i64
		}
	}
}

/// A short-term reference frame.
#[cfg_attr(verus_keep_ghost, verus_verify)]
fn short(f: &Frame) -> bool {
	f.reference && f.long_term.is_none()
}

/// The `LongTermFrameIdx` of a long-term reference frame.
#[cfg_attr(verus_keep_ghost, verus_verify)]
fn long(f: &Frame) -> Option<u32> {
	if f.reference { f.long_term } else { None }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Dpb {
	/// An empty buffer.
	#[cfg_attr(verus_keep_ghost, verus_spec(d => ensures d.wf(),))]
	pub fn new() -> Self {
		Self {
			frames: Vec::new(),
			max_long_term: None,
			last_output_poc: None,
		}
	}

	/// Forgets every frame without output, as on an error.
	#[cfg_attr(verus_keep_ghost, verus_spec(ensures final(self).wf(),))]
	pub fn clear(&mut self) {
		self.frames.clear();
		self.max_long_term = None;
		self.last_output_poc = None;
	}

	/// Sets frame `i`'s marking.
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
			i < old(self).frames.len(),
		ensures
			final(self).wf(),
			final(self).frames.len() == old(self).frames.len(),
	))]
	fn set(&mut self, i: usize, reference: bool, long_term: Option<u32>) {
		let mut f = self.frames.remove(i);
		f.reference = reference;
		f.long_term = long_term;
		self.frames.insert(i, f);
	}

	/// The reference frames, short- and long-term.
	#[cfg_attr(verus_keep_ghost, verus_spec(n => requires self.wf(), ensures n <= MAX_FRAMES,))]
	fn references(&self) -> usize {
		let mut n = 0;
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				n <= i <= self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			if self.frames[i].reference {
				n += 1;
			}
			i += 1;
		}
		n
	}

	/// `RefPicList0` of a P slice of the current picture (8.2.4.2.1, 8.2.4.3): `active` entries,
	/// `None` past the frames the buffer holds.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			self.wf(),
			cur.wf(),
		ensures
			r matches Ok(list) ==> list.len() == active && names(list@, self.count()),
	))]
	pub fn list0(
		&self,
		cur: &Current,
		active: usize,
		mods: Option<&[Modification]>,
	) -> Result<Vec<Option<usize>>, Error> {
		if active > MAX_LIST {
			return Err(Error::Range);
		}
		let n = self.frames.len();
		// Short-term frames by descending PicNum, then long-term ones by ascending
		// LongTermPicNum, each sorted by insertion.
		let mut shorts: Vec<usize> = Vec::new();
		let mut longs: Vec<usize> = Vec::new();
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				n == self.frames.len(),
				i <= n,
				shorts.len() <= i,
				longs.len() <= i,
				within(shorts@, n as nat),
				within(longs@, n as nat),
			decreases n - i,
		))]
		while i < n {
			let f = &self.frames[i];
			if short(f) {
				let num = cur.wrap(f.frame_num);
				let mut at = 0;
				#[cfg_attr(verus_keep_ghost, verus_spec(
					invariant
						n == self.frames.len(),
						at <= shorts.len(),
						within(shorts@, n as nat),
					decreases shorts.len() - at,
				))]
				while at < shorts.len() && cur.wrap(self.frames[shorts[at]].frame_num) >= num {
					at += 1;
				}
				shorts.insert(at, i);
			} else if let Some(idx) = long(f) {
				let mut at = 0;
				#[cfg_attr(verus_keep_ghost, verus_spec(
					invariant
						n == self.frames.len(),
						at <= longs.len(),
						within(longs@, n as nat),
					decreases longs.len() - at,
				))]
				while at < longs.len() && long(&self.frames[longs[at]]).unwrap_or(0) <= idx {
					at += 1;
				}
				longs.insert(at, i);
			}
			i += 1;
		}

		// Entries past `active` are discarded (8.2.4.2), and one spare entry follows, which the
		// modification process shifts into and drops (8.2.4.3).
		let mut list: Vec<Option<usize>> = Vec::new();
		let mut k = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				list.len() <= active,
				within(shorts@, n as nat),
				names(list@, n as nat),
			decreases shorts.len() - k,
		))]
		while k < shorts.len() && list.len() < active {
			list.push(Some(shorts[k]));
			k += 1;
		}
		let mut k = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				list.len() <= active,
				within(longs@, n as nat),
				names(list@, n as nat),
			decreases longs.len() - k,
		))]
		while k < longs.len() && list.len() < active {
			list.push(Some(longs[k]));
			k += 1;
		}
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				list.len() <= active + 1,
				names(list@, n as nat),
			decreases active + 1 - list.len(),
		))]
		while list.len() <= active {
			list.push(None);
		}

		if let Some(mods) = mods {
			self.modify(cur, &mut list, active, mods)?;
		}
		list.truncate(active);
		Ok(list)
	}

	/// `RefPicList0` and `RefPicList1` of a B slice of the current picture, whose
	/// `PicOrderCnt` is `poc` (8.2.4.2.3, 8.2.4.3): `active[X]` entries each, `None` past the
	/// frames the buffer holds. Frames a `frame_num` gap implies stay out under picture order
	/// count type 0, as `lsb` says it is, which leaves them none; under the others they take
	/// their places (8.2.5.2), though no slice may predict from them.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			self.wf(),
			cur.wf(),
		ensures
			r matches Ok((l0, l1)) ==> l0.len() == active0 && names(l0@, self.count())
				&& l1.len() == active1 && names(l1@, self.count()),
	))]
	#[expect(clippy::too_many_arguments, reason = "one list's size and modifications each")]
	pub fn lists_b(
		&self,
		cur: &Current,
		poc: i32,
		lsb: bool,
		active0: usize,
		active1: usize,
		mods0: Option<&[Modification]>,
		mods1: Option<&[Modification]>,
	) -> Result<Lists, Error> {
		if active0 > MAX_LIST || active1 > MAX_LIST {
			return Err(Error::Range);
		}
		let n = self.frames.len();
		// Short-term frames before the current picture by descending PicOrderCnt, those after it
		// by ascending, and long-term ones by ascending LongTermPicNum, each sorted by insertion.
		let mut before: Vec<usize> = Vec::new();
		let mut after: Vec<usize> = Vec::new();
		let mut longs: Vec<usize> = Vec::new();
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				n == self.frames.len(),
				i <= n,
				before.len() <= i,
				after.len() <= i,
				longs.len() <= i,
				within(before@, n as nat),
				within(after@, n as nat),
				within(longs@, n as nat),
			decreases n - i,
		))]
		while i < n {
			let f = &self.frames[i];
			if short(f) {
				if f.pic.is_some() || !lsb {
					let p = f.poc;
					if p < poc {
						let mut at = 0;
						#[cfg_attr(verus_keep_ghost, verus_spec(
							invariant
								n == self.frames.len(),
								at <= before.len(),
								within(before@, n as nat),
							decreases before.len() - at,
						))]
						while at < before.len() && self.frames[before[at]].poc >= p {
							at += 1;
						}
						before.insert(at, i);
					} else {
						let mut at = 0;
						#[cfg_attr(verus_keep_ghost, verus_spec(
							invariant
								n == self.frames.len(),
								at <= after.len(),
								within(after@, n as nat),
							decreases after.len() - at,
						))]
						while at < after.len() && self.frames[after[at]].poc <= p {
							at += 1;
						}
						after.insert(at, i);
					}
				}
			} else if let Some(idx) = long(f) {
				let mut at = 0;
				#[cfg_attr(verus_keep_ghost, verus_spec(
					invariant
						n == self.frames.len(),
						at <= longs.len(),
						within(longs@, n as nat),
					decreases longs.len() - at,
				))]
				while at < longs.len() && long(&self.frames[longs[at]]).unwrap_or(0) <= idx {
					at += 1;
				}
				longs.insert(at, i);
			}
			i += 1;
		}

		let mut l0 = self.concat(&before, &after, &longs);
		let mut l1 = self.concat(&after, &before, &longs);
		// With every short-term frame on one side of the current picture the initial lists
		// match, and list 1 swaps its first two entries.
		if (before.is_empty() || after.is_empty()) && l1.len() > 1 {
			let first = l1[0];
			let second = l1[1];
			l1[0] = second;
			l1[1] = first;
		}
		self.fit(&mut l0, active0);
		self.fit(&mut l1, active1);
		if let Some(mods) = mods0 {
			self.modify(cur, &mut l0, active0, mods)?;
		}
		if let Some(mods) = mods1 {
			self.modify(cur, &mut l1, active1, mods)?;
		}
		l0.truncate(active0);
		l1.truncate(active1);
		Ok((l0, l1))
	}

	/// `a`, `b`, then `c`, as list entries.
	#[cfg_attr(verus_keep_ghost, verus_spec(list =>
		requires
			within(a@, self.count()),
			within(b@, self.count()),
			within(c@, self.count()),
		ensures
			names(list@, self.count()),
	))]
	fn concat(&self, a: &[usize], b: &[usize], c: &[usize]) -> Vec<Option<usize>> {
		let mut list: Vec<Option<usize>> = Vec::new();
		let mut k = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				within(a@, self.count()),
				names(list@, self.count()),
			decreases a.len() - k,
		))]
		while k < a.len() {
			list.push(Some(a[k]));
			k += 1;
		}
		let mut k = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				within(b@, self.count()),
				names(list@, self.count()),
			decreases b.len() - k,
		))]
		while k < b.len() {
			list.push(Some(b[k]));
			k += 1;
		}
		let mut k = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				within(c@, self.count()),
				names(list@, self.count()),
			decreases c.len() - k,
		))]
		while k < c.len() {
			list.push(Some(c[k]));
			k += 1;
		}
		list
	}

	/// Cuts `list` to its first `active` entries (8.2.4.2) and pads it with `None` to
	/// `active + 1`, the spare the modification process shifts into (8.2.4.3).
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			names(old(list)@, self.count()),
		ensures
			final(list).len() == active + 1,
			names(final(list)@, self.count()),
	))]
	fn fit(&self, list: &mut Vec<Option<usize>>, active: usize) {
		list.truncate(active);
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				list.len() <= active + 1,
				names(list@, self.count()),
			decreases active + 1 - list.len(),
		))]
		while list.len() <= active {
			list.push(None);
		}
	}

	/// Applies `ref_pic_list_modification()` (8.2.4.3.1, 8.2.4.3.2) to `list`, which holds
	/// `active` entries and the spare.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			self.wf(),
			cur.wf(),
			old(list).len() == active + 1,
			names(old(list)@, self.count()),
		ensures
			final(list).len() == active + 1,
			names(final(list)@, self.count()),
	))]
	fn modify(
		&self,
		cur: &Current,
		list: &mut Vec<Option<usize>>,
		active: usize,
		mods: &[Modification],
	) -> Result<(), Error> {
		let max_pic_num = cur.max_frame_num as i64;
		let curr_pic_num = cur.frame_num as i64;
		let mut pred = curr_pic_num;
		let mut index = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				cur.wf(),
				max_pic_num == cur.max_frame_num,
				curr_pic_num == cur.frame_num,
				0 <= pred < max_pic_num,
				list.len() == active + 1,
				names(list@, self.count()),
			decreases mods.len() - index,
		))]
		while index < mods.len() {
			if index >= active {
				return Err(Error::Range);
			}
			let m = mods[index];
			let (frame, num, long) = if m.idc < 2 {
				// abs_diff_pic_num_minus1 is below MaxPicNum (7.4.3.1).
				let diff = m.value as i64 + 1;
				if diff > max_pic_num {
					return Err(Error::Range);
				}
				let mut no_wrap = if m.idc == 0 { pred - diff } else { pred + diff };
				if no_wrap < 0 {
					no_wrap += max_pic_num;
				} else if no_wrap >= max_pic_num {
					no_wrap -= max_pic_num;
				}
				pred = no_wrap;
				let pic_num = if no_wrap > curr_pic_num {
					no_wrap - max_pic_num
				} else {
					no_wrap
				};
				let frame = self.short_by_pic_num(cur, pic_num)?;
				// No command may name a frame a gap implied (8.2.5.2).
				if self.frames[frame].pic.is_none() {
					return Err(Error::Reference);
				}
				(frame, pic_num, false)
			} else {
				(self.long_by_index(m.value)?, m.value as i64, true)
			};
			// Insert at `index`, then drop the later duplicate of the same picture.
			list.insert(index, Some(frame));
			list.truncate(active + 1);
			let mut write = index + 1;
			let mut read = index + 1;
			#[cfg_attr(verus_keep_ghost, verus_spec(
				invariant
						list.len() == active + 1,
					index < active,
					index + 1 <= write <= read <= list.len(),
					names(list@, self.count()),
				decreases list.len() - read,
			))]
			while read < list.len() {
				let same = match list[read] {
					Some(i) => self.is(i, cur, num, long),
					None => false,
				};
				if !same {
					let entry = list[read];
					list[write] = entry;
					write += 1;
				}
				read += 1;
			}
			#[cfg_attr(verus_keep_ghost, verus_spec(
				invariant
					list.len() == active + 1,
					write <= list.len(),
					names(list@, self.count()),
				decreases list.len() - write,
			))]
			while write < list.len() {
				list[write] = None;
				write += 1;
			}
			index += 1;
		}
		Ok(())
	}

	/// Whether frame `i` has `PicNum` `num`, or with `long` `LongTermPicNum` `num`.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires i < self.frames.len(),))]
	fn is(&self, i: usize, cur: &Current, num: i64, long: bool) -> bool {
		let f = &self.frames[i];
		match f.long_term {
			Some(idx) => long && idx as i64 == num,
			None => !long && cur.wrap(f.frame_num) == num,
		}
	}

	/// The picture of entry `i` of a list [`list0`](Self::list0) built, unless a gap in
	/// `frame_num` implied it.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires i < self.count(),))]
	#[expect(clippy::manual_map, reason = "Verus takes no closure here")]
	pub fn get(&self, i: usize) -> Option<Ref> {
		let frame = &self.frames[i];
		match &frame.pic {
			Some(pic) => Some(Ref {
				pic: Arc::clone(pic),
				id: frame.id,
				poc: frame.poc,
				long_term: frame.long_term.is_some(),
			}),
			None => None,
		}
	}

	/// Marks frames for the gap before `frame_num` (8.2.5.2): each missing number becomes a
	/// short-term frame with no samples, through the sliding window, in a buffer of `size`
	/// frames. Appends to `out` the frames to output that storing them bumped.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
			cur.wf(),
		ensures
			final(self).wf(),
	))]
	pub fn fill_gap(
		&mut self,
		prev_ref_frame_num: u32,
		cur: &Current,
		size: usize,
		id: &mut u64,
		out: &mut Vec<Arc<Picture>>,
	) -> Result<(), Error> {
		let max = cur.max_frame_num;
		if prev_ref_frame_num >= max {
			return Err(Error::Reference);
		}
		let mut num = if prev_ref_frame_num + 1 == max {
			0
		} else {
			prev_ref_frame_num + 1
		};
		// The numbers from `num` up to the current one, wrapping, at most MaxFrameNum.
		let steps = if cur.frame_num >= num {
			cur.frame_num - num
		} else {
			cur.frame_num + max - num
		};
		let mut k = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				cur.wf(),
				max == cur.max_frame_num,
				num < max,
				k <= steps,
			decreases steps - k,
		))]
		while k < steps {
			self.sliding_window(&cur.with_frame_num(num))?;
			if *id == u64::MAX {
				return Err(Error::Range);
			}
			*id += 1;
			self.store(
				Frame {
					pic: None,
					id: *id,
					frame_num: num,
					long_term: None,
					reference: true,
					output: false,
					poc: 0,
				},
				size,
				out,
			)?;
			num = if num + 1 == max { 0 } else { num + 1 };
			k += 1;
			// Once every short-term reference is inferred, each step only swaps the oldest
			// inferred frame for a new one, freeing the slot the new one takes, so pictures
			// waiting for output stay put and only the last `max_refs` steps leave a trace.
			let left = steps - k;
			if left as usize > cur.max_refs && self.settled(cur) {
				let skip = left - cur.max_refs as u32;
				num = ((num as u64 + skip as u64) % max as u64) as u32;
				k += skip;
			}
		}
		Ok(())
	}

	/// Whether the references fill the window, every short-term one inferred.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires self.wf(), cur.wf(),))]
	fn settled(&self, cur: &Current) -> bool {
		if self.references() < cur.max_refs {
			return false;
		}
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				i <= self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			let f = &self.frames[i];
			if short(f) && f.pic.is_some() {
				return false;
			}
			i += 1;
		}
		true
	}

	/// The sliding window (8.2.5.3): with the buffer's references full, the short-term frame with
	/// the smallest `FrameNumWrap` stops being a reference.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
			cur.wf(),
		ensures
			final(self).wf(),
			final(self).count() == old(self).count(),
	))]
	fn sliding_window(&mut self, cur: &Current) -> Result<(), Error> {
		if self.references() < cur.max_refs {
			return Ok(());
		}
		let mut oldest: Option<usize> = None;
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				i <= self.frames.len(),
				oldest matches Some(o) ==> o < self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			if short(&self.frames[i]) {
				let older = match oldest {
					Some(o) => cur.wrap(self.frames[i].frame_num) < cur.wrap(self.frames[o].frame_num),
					None => true,
				};
				if older {
					oldest = Some(i);
				}
			}
			i += 1;
		}
		match oldest {
			Some(i) => {
				let long_term = self.frames[i].long_term;
				self.set(i, false, long_term);
				Ok(())
			}
			// Every reference is long-term, so the window has nothing to drop (8.2.5.3).
			None => Err(Error::Reference),
		}
	}

	/// Marks the references after decoding a reference picture (8.2.5.1), returning whether the
	/// current picture is long-term and at which index. `idr` holds an IDR picture's
	/// `long_term_reference_flag`, and `ops` is `None` for the sliding window.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
			cur.wf(),
		ensures
			final(self).wf(),
	))]
	pub fn mark(&mut self, cur: &Current, idr: Option<bool>, ops: Option<&[Mmco]>) -> Result<Option<u32>, Error> {
		if let Some(long_term) = idr {
			self.unmark_all();
			self.max_long_term = if long_term { Some(0) } else { None };
			return Ok(self.max_long_term);
		}
		let Some(ops) = ops else {
			self.sliding_window(cur)?;
			return Ok(None);
		};
		let curr_pic_num = cur.frame_num as i64;
		let mut current_long = None;
		let mut k = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				cur.wf(),
				curr_pic_num == cur.frame_num,
			decreases ops.len() - k,
		))]
		while k < ops.len() {
			match ops[k] {
				Mmco::ForgetShort(diff) => {
					let i = self.short_by_pic_num(cur, curr_pic_num - diff as i64 - 1)?;
					self.set(i, false, None);
				}
				Mmco::ForgetLong(num) => {
					let i = self.long_by_index(num)?;
					self.set(i, false, None);
				}
				Mmco::ShortToLong(diff, idx) => {
					let i = self.short_by_pic_num(cur, curr_pic_num - diff as i64 - 1)?;
					// A frame a gap implies never becomes long-term (8.2.5.2 d).
					if self.frames[i].pic.is_none() {
						return Err(Error::Reference);
					}
					self.check_long_index(idx)?;
					self.forget_long_index(idx);
					self.set(i, true, Some(idx));
				}
				Mmco::MaxLong(plus1) => {
					self.max_long_term = if plus1 == 0 { None } else { Some(plus1 - 1) };
					let mut i = 0;
					#[cfg_attr(verus_keep_ghost, verus_spec(
						invariant
							self.wf(),
							i <= self.frames.len(),
						decreases self.frames.len() - i,
					))]
					while i < self.frames.len() {
						let beyond = match self.frames[i].long_term {
							Some(idx) => plus1 == 0 || idx > plus1 - 1,
							None => false,
						};
						if beyond {
							self.set(i, false, None);
						}
						i += 1;
					}
				}
				Mmco::ForgetAll => {
					self.unmark_all();
					self.max_long_term = None;
					current_long = None;
				}
				Mmco::CurrentToLong(idx) => {
					self.check_long_index(idx)?;
					self.forget_long_index(idx);
					current_long = Some(idx);
				}
			}
			k += 1;
		}
		Ok(current_long)
	}

	/// Marks every frame unused for reference.
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			final(self).count() == old(self).count(),
	))]
	fn unmark_all(&mut self) {
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				self.frames.len() == old(self).frames.len(),
				i <= self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			self.set(i, false, None);
			i += 1;
		}
	}

	/// The short-term frame whose `PicNum` is `pic_num`.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			self.wf(),
		ensures
			r matches Ok(i) ==> i < self.frames.len(),
	))]
	fn short_by_pic_num(&self, cur: &Current, pic_num: i64) -> Result<usize, Error> {
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				i <= self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			let f = &self.frames[i];
			if short(f) && cur.wrap(f.frame_num) == pic_num {
				return Ok(i);
			}
			i += 1;
		}
		Err(Error::Reference)
	}

	/// The long-term frame whose `LongTermPicNum` is `num`.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			self.wf(),
		ensures
			r matches Ok(i) ==> i < self.frames.len(),
	))]
	fn long_by_index(&self, num: u32) -> Result<usize, Error> {
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				i <= self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			if long(&self.frames[i]) == Some(num) {
				return Ok(i);
			}
			i += 1;
		}
		Err(Error::Reference)
	}

	/// A `long_term_frame_idx` must not exceed `MaxLongTermFrameIdx` (7.4.3.3).
	fn check_long_index(&self, idx: u32) -> Result<(), Error> {
		match self.max_long_term {
			Some(max) if idx <= max => Ok(()),
			_ => Err(Error::Reference),
		}
	}

	/// Unmarks the long-term frame at `idx`, which another frame is taking.
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			final(self).count() == old(self).count(),
	))]
	fn forget_long_index(&mut self, idx: u32) {
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				self.frames.len() == old(self).frames.len(),
				i <= self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			if self.frames[i].long_term == Some(idx) {
				self.set(i, false, None);
			}
			i += 1;
		}
	}

	/// Checks that the references fit `max_num_ref_frames` once the current picture joins them
	/// (8.2.5.4's constraint).
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			self.wf(),
			cur.wf(),
	))]
	pub fn check_references(&self, cur: &Current, current: bool) -> Result<(), Error> {
		if self.references() + current as usize > cur.max_refs {
			return Err(Error::Reference);
		}
		Ok(())
	}

	/// Drops frames neither referenced nor waiting for output.
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			final(self).count() <= old(self).count(),
	))]
	fn prune(&mut self) {
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.frames.len() <= old(self).frames.len(),
				i <= self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			if self.frames[i].reference || self.frames[i].output {
				i += 1;
			} else {
				self.frames.remove(i);
			}
		}
	}

	/// Outputs the frame waiting with the smallest `PicOrderCnt` (C.4.5.3), if any.
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
	))]
	pub fn bump(&mut self) -> Option<Arc<Picture>> {
		let mut first: Option<usize> = None;
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				i <= self.frames.len(),
				first matches Some(f) ==> f < self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			if self.frames[i].output {
				let earlier = match first {
					Some(f) => self.frames[i].poc < self.frames[f].poc,
					None => true,
				};
				if earlier {
					first = Some(i);
				}
			}
			i += 1;
		}
		let i = first?;
		self.last_output_poc = Some(self.frames[i].poc);
		let mut f = self.frames.remove(i);
		f.output = false;
		// Only frames with samples wait for output.
		let pic = f.pic.clone();
		self.frames.insert(i, f);
		self.prune();
		pic
	}

	/// Outputs every frame waiting, in order, and forgets the rest, as an IDR picture or
	/// `memory_management_control_operation` 5 does (C.4.4).
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
	))]
	pub fn flush(&mut self, out: &mut Vec<Arc<Picture>>) {
		// Each bump takes a frame off the wait, so the frames bound the bumps.
		let mut budget = self.frames.len();
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant self.wf(), decreases budget,))]
		while budget > 0 {
			match self.bump() {
				Some(pic) => out.push(pic),
				None => break,
			}
			budget -= 1;
		}
		self.prune();
		// What follows starts a new sequence of picture order counts (8.2.1).
		self.last_output_poc = None;
	}

	/// Whether a frame at `poc` would be output after one that follows it, which a stream that
	/// breaks its `max_num_reorder_frames` leaves the buffer no order to avoid.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires self.wf(),))]
	fn late(&self, poc: i32) -> bool {
		match self.last_output_poc {
			Some(last) => poc < last,
			None => false,
		}
	}

	/// Whether every frame waiting for output follows `poc`.
	#[cfg_attr(verus_keep_ghost, verus_spec(requires self.wf(),))]
	fn ahead(&self, poc: i32) -> bool {
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				i <= self.frames.len(),
			decreases self.frames.len() - i,
		))]
		while i < self.frames.len() {
			if self.frames[i].output && self.frames[i].poc <= poc {
				return false;
			}
			i += 1;
		}
		true
	}

	/// Stores the current picture once decoded and marked (C.4.5.1, C.4.5.2), bumping frames out
	/// to `out` while the buffer of `size` frames, from [`size`], is full. A picture that
	/// precedes one already output in output order is an [`Error::Order`], as the stream breaks
	/// its declared reorder limit: it is never output, and only a reference one is kept.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
	))]
	pub fn store(&mut self, mut frame: Frame, size: usize, out: &mut Vec<Arc<Picture>>) -> Result<(), Error> {
		if size == 0 || size > MAX_FRAMES {
			return Err(Error::Level);
		}
		self.prune();
		// Each bump takes a frame off the wait, so the frames bound the bumps.
		let mut budget = self.frames.len();
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				1 <= size <= MAX_FRAMES,
			decreases budget,
		))]
		while self.frames.len() >= size {
			// A non-reference picture ahead of everything waiting goes straight out (C.4.5.2),
			// as it can once bumping leaves only references behind.
			if !frame.reference && self.ahead(frame.poc) {
				if self.late(frame.poc) {
					return Err(Error::Order);
				}
				self.last_output_poc = Some(frame.poc);
				if let Some(pic) = frame.pic {
					out.push(pic);
				}
				return Ok(());
			}
			// With nothing left to output, every frame is a reference: the stream holds more
			// references than its buffer.
			if budget == 0 {
				return Err(Error::Reference);
			}
			budget -= 1;
			match self.bump() {
				Some(pic) => out.push(pic),
				None => return Err(Error::Reference),
			}
		}
		// A frame a gap implies never waits for output, and has no picture order count to follow.
		let late = frame.output && self.late(frame.poc);
		if late {
			// A late reference picture still predicts what follows it, though it is never output.
			frame.output = false;
		}
		if !late || frame.reference {
			self.frames.push(frame);
		}
		if late {
			return Err(Error::Order);
		}
		Ok(())
	}
}

// Picture order counts take no part in what Verus proves of the buffer, and only the unproven
// decoder sets them.
#[cfg(not(verus_keep_ghost))]
impl Dpb {
	/// How many frames wait for output.
	pub fn waiting(&self) -> usize {
		self.frames.iter().filter(|f| f.output).count()
	}

	/// Gives each frame a `frame_num` gap implied after id `since` the picture order count `poc`
	/// derives from its `FrameNum` (8.2.5.2).
	pub fn order_inferred(&mut self, since: u64, poc: impl Fn(u32) -> Result<i32, Error>) -> Result<(), Error> {
		for f in &mut self.frames {
			if f.pic.is_none() && f.id > since {
				f.poc = poc(f.frame_num)?;
			}
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn current(frame_num: u32, max_frame_num: u32, max_refs: usize) -> Current {
		Current {
			frame_num,
			max_frame_num,
			max_refs,
		}
	}

	/// A buffer of decoded short-term references numbered `nums`, none waiting for output.
	fn dpb(nums: &[u32]) -> Dpb {
		let mut dpb = Dpb::new();
		for (id, &frame_num) in nums.iter().enumerate() {
			dpb.frames.push(Frame {
				pic: Some(Arc::new(Picture::tiny(id as u64))),
				id: id as u64,
				frame_num,
				long_term: None,
				reference: true,
				output: false,
				poc: 0,
			});
		}
		dpb
	}

	/// A frame waiting for output at `poc`.
	fn waiting(id: u64, poc: i32, reference: bool) -> Frame {
		Frame {
			pic: Some(Arc::new(Picture::tiny(id))),
			id,
			frame_num: id as u32,
			long_term: None,
			reference,
			output: true,
			poc,
		}
	}

	/// A picture behind one already output is refused before it waits, until an IDR picture or
	/// MMCO 5 (a flush or clear) starts the counts over.
	#[test]
	fn store_refuses_earlier_poc() {
		let mut held = Dpb::new();
		let mut out = Vec::new();
		held.store(waiting(0, 130, false), 3, &mut out).unwrap();
		assert!(held.bump().is_some());
		// The buffer has room, but 4 still follows the 130 already output. A reference picture
		// stays to predict from, never waiting for output.
		assert_eq!(held.store(waiting(1, 4, false), 3, &mut out), Err(Error::Order));
		assert!(held.frames.is_empty());
		assert_eq!(held.store(waiting(1, 4, true), 3, &mut out), Err(Error::Order));
		assert_eq!((held.frames.len(), held.frames[0].output), (1, false));
		assert!(held.bump().is_none());
		// An equal count is no violation.
		held.store(waiting(2, 130, false), 3, &mut out).unwrap();
		held.flush(&mut out);
		held.store(waiting(3, 0, false), 3, &mut out).unwrap();
		assert!(held.bump().is_some());
		held.store(waiting(4, 9, false), 3, &mut out).unwrap();
		assert!(held.bump().is_some());
		held.clear();
		held.store(waiting(5, 0, false), 3, &mut out).unwrap();
	}

	/// A picture bumped to make room is the last output, and one that then follows it is refused,
	/// whether it would wait or go straight out.
	#[test]
	fn store_refuses_after_bump_for_room() {
		let mut out = Vec::new();
		// One frame of buffer: 130 goes out for 4, which is refused (moq-dev/kodecs#151).
		let mut held = Dpb::new();
		held.store(waiting(0, 130, false), 1, &mut out).unwrap();
		assert_eq!(held.store(waiting(1, 4, true), 1, &mut out), Err(Error::Order));
		assert_eq!(out.len(), 1);
		assert_eq!((held.frames.len(), held.frames[0].output), (1, false));
		// A non-reference picture ahead of everything waiting goes straight out, after 130.
		let mut held = Dpb::new();
		out.clear();
		held.store(waiting(0, 130, true), 1, &mut out).unwrap();
		assert_eq!(held.store(waiting(1, 140, false), 1, &mut out), Ok(()));
		assert_eq!(out.len(), 2);
		assert_eq!(held.store(waiting(2, 135, false), 1, &mut out), Err(Error::Order));
		assert_eq!(out.len(), 2);
		held.store(waiting(3, 150, false), 1, &mut out).unwrap();
		assert_eq!(out.len(), 3);
	}

	/// A command naming a picture the buffer lacks is an error, not ignored.
	#[test]
	fn mmco_names_missing_picture() {
		let cur = current(3, 16, 4);
		// PicNum 2 is held; PicNum 0 (difference 3) is not.
		let mut held = dpb(&[1, 2]);
		assert_eq!(held.mark(&cur, None, Some(&[Mmco::ForgetShort(0)])), Ok(None));
		assert!(!held.frames[1].reference);
		assert_eq!(
			dpb(&[1, 2]).mark(&cur, None, Some(&[Mmco::ForgetShort(2)])),
			Err(Error::Reference)
		);
		assert_eq!(
			dpb(&[1, 2]).mark(&cur, None, Some(&[Mmco::ForgetLong(0)])),
			Err(Error::Reference)
		);
		// No long-term index is allowed until MaxLongTermFrameIdx is set.
		assert_eq!(
			dpb(&[1, 2]).mark(&cur, None, Some(&[Mmco::CurrentToLong(0)])),
			Err(Error::Reference)
		);
	}

	/// The initial list orders short-term frames by descending `PicNum`, wrapping, and a
	/// modification moves one to the front.
	#[test]
	fn list0_order_and_modification() {
		// FrameNum 14 and 15 wrap below the current 1, so 0 comes first, then 15 and 14.
		let held = dpb(&[14, 0, 15]);
		let cur = current(1, 16, 4);
		assert_eq!(held.list0(&cur, 3, None), Ok(vec![Some(1), Some(2), Some(0)]));
		// Fewer frames than entries leaves the rest empty, and more drops the tail.
		assert_eq!(held.list0(&cur, 4, None), Ok(vec![Some(1), Some(2), Some(0), None]));
		assert_eq!(held.list0(&cur, 1, None), Ok(vec![Some(1)]));
		// PicNum 1 - 3 = -2, FrameNum 14, to the front.
		let mods = [Modification { idc: 0, value: 2 }];
		assert_eq!(held.list0(&cur, 3, Some(&mods)), Ok(vec![Some(0), Some(1), Some(2)]));
	}

	/// B slices' lists order frames by picture order count around the current picture's, and
	/// list 1 swaps its first two entries when it matches list 0. A frame a gap implied takes
	/// its place only once it has a picture order count, under types 1 and 2.
	#[test]
	fn lists_b_order() {
		let mut held = dpb(&[0, 1, 2]);
		held.frames[0].poc = 0;
		held.frames[1].pic = None;
		held.frames[2].poc = 4;
		held.order_inferred(0, |frame_num| Ok(8 * frame_num as i32)).unwrap();
		assert_eq!(held.frames[1].poc, 8);
		assert_eq!(held.frames[0].poc, 0, "frames from before the gap keep theirs");
		let cur = current(3, 16, 4);
		assert_eq!(
			held.lists_b(&cur, 6, false, 3, 3, None, None),
			Ok((vec![Some(2), Some(0), Some(1)], vec![Some(1), Some(2), Some(0)]))
		);
		// No modification may name the inferred frame, PicNum 1.
		let inferred = [Modification { idc: 0, value: 1 }];
		assert_eq!(
			held.lists_b(&cur, 6, false, 3, 3, Some(&inferred), None),
			Err(Error::Reference)
		);
		// Under type 0 the inferred frame stays out, every frame precedes the current
		// picture, and list 1 swaps.
		assert_eq!(
			held.lists_b(&cur, 6, true, 2, 2, None, None),
			Ok((vec![Some(2), Some(0)], vec![Some(0), Some(2)]))
		);
	}

	/// A modification past the list's end, or naming a missing picture, is an error.
	#[test]
	fn list0_modification_errors() {
		let held = dpb(&[0, 1]);
		let cur = current(2, 16, 4);
		let twice = [Modification { idc: 0, value: 0 }, Modification { idc: 0, value: 0 }];
		assert_eq!(held.list0(&cur, 1, Some(&twice)), Err(Error::Range));
		let missing = [Modification { idc: 0, value: 4 }];
		assert_eq!(held.list0(&cur, 2, Some(&missing)), Err(Error::Reference));
		let long = [Modification { idc: 2, value: 0 }];
		assert_eq!(held.list0(&cur, 2, Some(&long)), Err(Error::Reference));
		let too_far = [Modification { idc: 0, value: 16 }];
		assert_eq!(held.list0(&cur, 2, Some(&too_far)), Err(Error::Range));
	}

	/// A frame a gap implied may not become long-term (8.2.5.2 d), but a decoded one may.
	#[test]
	fn long_term_refuses_inferred() {
		let cur = current(3, 16, 4);
		// PicNum 1 is inferred, PicNum 2 decoded.
		let held = || {
			let mut held = dpb(&[1, 2]);
			held.frames[0].pic = None;
			held
		};
		let promote = |diff| [Mmco::MaxLong(1), Mmco::ShortToLong(diff, 0)];
		assert_eq!(held().mark(&cur, None, Some(&promote(1))), Err(Error::Reference));
		let mut held = held();
		assert_eq!(held.mark(&cur, None, Some(&promote(0))), Ok(None));
		assert_eq!(held.frames[1].long_term, Some(0));
	}

	/// A gap in `frame_num` fills with sample-less references through the sliding window,
	/// wrapping at `MaxFrameNum`.
	#[test]
	fn gap_wraps() {
		let mut held = dpb(&[13]);
		let mut id = 10;
		let mut out = Vec::new();
		held.fill_gap(13, &current(2, 16, 2), 4, &mut id, &mut out).unwrap();
		// 14, 15, 0, and 1 fill the gap; the window keeps the last two as references.
		let refs: Vec<u32> = held
			.frames
			.iter()
			.filter(|f| f.reference)
			.map(|f| f.frame_num)
			.collect();
		assert_eq!(refs, [0, 1]);
		assert_eq!(id, 14);
		assert!(out.is_empty());
	}

	/// A long gap leaves the same frames as stepping through it would: the last `max_refs`
	/// inferred numbers, the real reference long gone.
	#[test]
	fn long_gap_skips() {
		let mut held = dpb(&[0]);
		let mut id = 0;
		let mut out = Vec::new();
		held.fill_gap(0, &current(60000, 65536, 3), 4, &mut id, &mut out)
			.unwrap();
		let refs: Vec<u32> = held
			.frames
			.iter()
			.filter(|f| f.reference)
			.map(|f| f.frame_num)
			.collect();
		assert_eq!(refs, [59997, 59998, 59999]);
		// Three steps displace the real reference, then the last three refill the window.
		assert_eq!(id, 6);
	}

	/// A picture waiting for output doesn't stop a long gap from skipping, and stays waiting
	/// when the buffer has room beside the window.
	#[test]
	fn long_gap_skips_past_waiting_picture() {
		let mut held = dpb(&[0]);
		held.frames[0].output = true;
		let mut id = 0;
		let mut out = Vec::new();
		held.fill_gap(0, &current(60000, 65536, 1), 2, &mut id, &mut out)
			.unwrap();
		assert!(out.is_empty());
		let frames: Vec<(u32, bool, bool)> = held
			.frames
			.iter()
			.map(|f| (f.frame_num, f.reference, f.output))
			.collect();
		assert_eq!(frames, [(0, false, true), (59999, true, false)]);
		// The first step displaces the real reference, then only the last refills the window.
		assert_eq!(id, 2);
	}

	/// In a one-frame buffer, a non-reference picture after a waiting reference goes out
	/// straight after it, though the reference keeps the frame.
	#[test]
	fn full_buffer_outputs_non_reference() {
		let mut held = Dpb::new();
		let frame = |tag, reference, poc| Frame {
			pic: Some(Arc::new(Picture::tiny(tag))),
			id: tag,
			frame_num: 0,
			long_term: None,
			reference,
			output: true,
			poc,
		};
		let mut out = Vec::new();
		held.store(frame(0, true, 0), 1, &mut out).unwrap();
		assert!(out.is_empty());
		held.store(frame(1, false, 2), 1, &mut out).unwrap();
		let tags: Vec<u64> = out.iter().map(|pic| pic.tag()).collect();
		assert_eq!(tags, [0, 1]);
		assert_eq!(held.frames.len(), 1);
		// A second reference has nowhere to go.
		assert_eq!(held.store(frame(2, true, 4), 1, &mut out), Err(Error::Reference));
	}
}
