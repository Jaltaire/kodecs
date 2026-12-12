//! Slice data (7.3.4): each macroblock parsed, predicted, and reconstructed into the picture.

mod cabac;
pub(super) mod inter;

use super::cabac::{Engine, State as EngineState};
use super::intra::{self, Edges};
use super::macroblock::{self, Context, Kind, Mb, raster};
use super::mc::{Kernels, PAD, Plane};
use super::picture::Picture;
use super::refs::Ref;
use super::state::Mbs;
use super::tables::chroma_qp;
use super::transform::{self, Scaling};
use crate::syntax::{BitReader, Error, Level, SliceType, WeightTable};

/// How inter predictions are weighted (8.4.2.3).
#[derive(Debug, Clone, Copy)]
pub enum Weighting<'a> {
	/// Bi-prediction averages, and single-list prediction copies.
	Default,
	/// The slice header's weights.
	Explicit(&'a WeightTable),
	/// Bi-prediction weighted by picture order distance (`weighted_bipred_idc` 2).
	Implicit,
}

/// What decoding a slice's macroblocks needs.
pub struct Slice<'a> {
	/// The kernel table.
	pub kernels: &'a Kernels,
	/// The picture being decoded.
	pub pic: &'a mut Picture,
	/// The picture's per-macroblock state.
	pub mbs: &'a mut Mbs,
	/// `RefPicList0` and `RefPicList1`, `None` where a list holds no picture.
	pub refs: [&'a [Option<Ref>]; 2],
	/// I, P, or B.
	pub kind: SliceType,
	/// The slice's index into the picture's deblocking parameters.
	pub index: u32,
	/// `first_mb_in_slice`.
	pub first: usize,
	/// `PicHeightInMbs`.
	pub height: usize,
	/// `QPY` of the previous macroblock, which [`decode`](Self::decode) loads from its cursor.
	pub qp: i32,
	/// `constrained_intra_pred_flag`.
	pub constrained: bool,
	/// `chroma_qp_index_offset` and `second_chroma_qp_index_offset`.
	pub chroma_qp_offset: [i32; 2],
	/// `transform_8x8_mode_flag` in the PPS.
	pub transform_8x8: bool,
	/// Whether the SPS uses High profile's longer CAVLC level prefixes.
	pub extended_levels: bool,
	/// The effective scaling lists from the PPS and SPS.
	pub scaling: Scaling<'a>,
	/// The current picture's `PicOrderCnt`.
	pub poc: i32,
	/// `direct_spatial_mv_pred_flag`.
	pub direct_spatial: bool,
	/// `direct_8x8_inference_flag`.
	pub direct_8x8: bool,
	/// The level's motion vector range, from [`mv_range`].
	pub mv_range: [(i32, i32); 2],
	/// How predictions are weighted.
	pub weighting: Weighting<'a>,
	/// `mb_qp_delta` of the previous macroblock in the slice, 0 where it had none, which
	/// [`decode`](Self::decode) loads from its cursor.
	pub last_qp_delta: i32,
	/// CABAC's `Abs(mvd_lX)` of each 4x4 block of the current macroblock, saturated.
	pub mvd_ctx: [[[u8; 2]; 16]; 2],
	/// CABAC's 8x8 blocks of the current macroblock whose `ref_idx_lX` is above 0, by list.
	pub ref_ctx: [u8; 2],
}

/// How far a slice's data has decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
	/// The next macroblock, or whether one follows, needs more of the slice's data.
	More,
	/// The slice's last macroblock is decoded; [`Cursor::finish`] checks what follows it.
	Done,
}

/// Where a slice's decoding stands between pieces of its data.
pub struct Cursor {
	/// The next macroblock's address.
	pub addr: usize,
	/// `QPY` of the last macroblock decoded.
	qp: i32,
	/// `mb_qp_delta` of the last macroblock decoded.
	last_qp_delta: i32,
	entropy: Entropy,
}

#[expect(
	clippy::large_enum_variant,
	reason = "a slice has one cursor, so boxing the engine's state would only add an allocation per slice"
)]
enum Entropy {
	Cavlc(Cavlc),
	Cabac(Cabac),
}

/// Where CAVLC slice data stands: the next syntax element and the bit it starts at.
struct Cavlc {
	/// The RBSP bit the next syntax element starts at.
	pos: usize,
	/// Whether `mb_skip_run` comes next, rather than a macroblock.
	run: bool,
	/// Whether `more_rbsp_data()` decides what comes next.
	check: bool,
	/// The bytes from `pos` on already searched for set bits, and how many those held, so data
	/// arriving a byte at a time is searched once.
	scanned: usize,
	ones: u32,
	/// The stop bit, found once the RBSP is whole.
	stop: Option<usize>,
}

impl Cavlc {
	/// Moves on to the syntax element at bit `pos`.
	fn advance(&mut self, pos: usize, run: bool, check: bool) {
		*self = Self {
			pos,
			run,
			check,
			scanned: pos / 8,
			ones: 0,
			stop: self.stop,
		};
	}

	/// `more_rbsp_data()` (7.2) at `pos`, or `None` until the data so far tells: a set bit after
	/// `pos` that isn't the RBSP's last, its stop bit.
	fn more_data(&mut self, rbsp: &[u8], complete: bool) -> Result<Option<bool>, Error> {
		if complete {
			let stop = self.stop(rbsp)?;
			return match self.pos.cmp(&stop) {
				std::cmp::Ordering::Less => Ok(Some(true)),
				std::cmp::Ordering::Equal => Ok(Some(false)),
				// The last macroblock read past the stop bit.
				std::cmp::Ordering::Greater => Err(Error::Eof),
			};
		}
		Ok(self.ones(rbsp, 2).then_some(true))
	}

	/// Whether the stop bit can still follow the picture's last macroblock, ending at `pos`, or
	/// `None` until the data so far tells: a last macroblock that read the stop bit is damaged,
	/// and its picture must not go out.
	fn stop_follows(&mut self, rbsp: &[u8], complete: bool) -> Result<Option<()>, Error> {
		if complete {
			if self.pos > self.stop(rbsp)? {
				return Err(Error::Eof);
			}
			return Ok(Some(()));
		}
		Ok(self.ones(rbsp, 1).then_some(()))
	}

	/// The RBSP's stop bit, once it is whole.
	fn stop(&mut self, rbsp: &[u8]) -> Result<usize, Error> {
		match self.stop {
			Some(stop) => Ok(stop),
			None => Ok(*self.stop.insert(stop_bit(rbsp)?)),
		}
	}

	/// Whether the data so far holds `want` set bits from `pos` on.
	fn ones(&mut self, rbsp: &[u8], want: u32) -> bool {
		while self.ones < want
			&& let Some(&byte) = rbsp.get(self.scanned)
		{
			let mask = if self.scanned == self.pos / 8 {
				0xff >> (self.pos % 8)
			} else {
				0xff
			};
			self.ones += (byte & mask).count_ones();
			self.scanned += 1;
		}
		self.ones >= want
	}
}

/// Where CABAC slice data stands.
struct Cabac {
	/// The slice header's length in RBSP bits, which `cabac_alignment_one_bit`s follow.
	header_bits: usize,
	/// The column of [`CABAC_INIT`](super::tables::CABAC_INIT) the slice initialises from.
	column: usize,
	/// The engine, once started.
	engine: Option<EngineState>,
}

impl Cursor {
	/// The start of a slice's data, after a header `header_bits` RBSP bits long, at macroblock
	/// `first` with `SliceQPY` `qp`; `cabac_init_idc` for a CABAC slice of `kind`.
	pub fn new(first: usize, qp: i32, header_bits: usize, kind: SliceType, cabac: Option<u8>) -> Self {
		let entropy = match cabac {
			Some(init_idc) => Entropy::Cabac(Cabac {
				header_bits,
				column: if kind == SliceType::I {
					0
				} else {
					1 + usize::from(init_idc)
				},
				engine: None,
			}),
			None => Entropy::Cavlc(Cavlc {
				pos: header_bits,
				run: true,
				check: false,
				scanned: header_bits / 8,
				ones: 0,
				stop: None,
			}),
		};
		Self {
			addr: first,
			qp,
			last_qp_delta: 0,
			entropy,
		}
	}

	/// Checks, once the whole RBSP has arrived and [`Slice::decode`] returned
	/// [`Progress::Done`], that the RBSP's trailing bits follow the slice's last macroblock and
	/// nothing else does.
	pub fn finish(&mut self, rbsp: &[u8]) -> Result<(), Error> {
		match &mut self.entropy {
			Entropy::Cavlc(cavlc) => match cavlc.more_data(rbsp, true)? {
				Some(false) => Ok(()),
				_ => Err(Error::Range),
			},
			Entropy::Cabac(Cabac {
				engine: Some(saved), ..
			}) => Engine::resume(rbsp, saved.clone()).finish(),
			Entropy::Cabac(_) => Err(Error::Eof),
		}
	}
}

/// The position of an RBSP's stop bit, its last set bit.
fn stop_bit(rbsp: &[u8]) -> Result<usize, Error> {
	let last = rbsp.iter().rposition(|&b| b != 0).ok_or(Error::NoStopBit)?;
	Ok(8 * last + 7 - rbsp[last].trailing_zeros() as usize)
}

/// The macroblocks around the current one, by address, where available (6.4.9).
#[derive(Debug, Clone, Copy)]
struct Around {
	addr: usize,
	a: Option<usize>,
	b: Option<usize>,
	c: Option<usize>,
	d: Option<usize>,
}

/// The current macroblock's motion so far: each 4x4 block's vector by list, raster order, and
/// each 8x8 block's reference index by list, -1 where unused.
#[derive(Debug, Clone, Copy)]
struct Motion {
	mv: [[[i32; 2]; 16]; 2],
	ref_idx: [[i8; 4]; 2],
}

impl Motion {
	fn new() -> Self {
		Self {
			mv: [[[0; 2]; 16]; 2],
			ref_idx: [[-1; 4]; 2],
		}
	}
}

/// `luma4x4BlkIdx` of the 4x4 block at (`x`, `y`) (6.4.13.1).
pub(super) fn blk_index(x: usize, y: usize) -> usize {
	8 * (y / 2) + 4 * (x / 2) + 2 * (y % 2) + (x % 2)
}

/// The 8x8 block holding the 4x4 block at (`x`, `y`).
fn part8(x: usize, y: usize) -> usize {
	x / 2 + 2 * (y / 2)
}

impl Slice<'_> {
	/// Fails a motion vector outside the level's range.
	fn check_mv(&self, mv: [i32; 2]) -> Result<(), Error> {
		for (v, (min, max)) in mv.into_iter().zip(self.mv_range) {
			if v < min || v > max {
				return Err(Error::Range);
			}
		}
		Ok(())
	}

	/// Decodes the macroblocks the slice data so far completes, from where `cursor` stands.
	///
	/// `rbsp` is the slice's RBSP as far as it has arrived, and `complete` says whether that is
	/// all of it. Each macroblock is attempted on the bytes there, and committed only once it
	/// decodes without reading past them; otherwise the attempt is undone and the call returns
	/// [`Progress::More`]. So the macroblocks decoded, and any error, are the same however the
	/// RBSP is split.
	pub fn decode(&mut self, rbsp: &[u8], complete: bool, cursor: &mut Cursor) -> Result<Progress, Error> {
		self.qp = cursor.qp;
		self.last_qp_delta = cursor.last_qp_delta;
		let result = match &mut cursor.entropy {
			Entropy::Cavlc(cavlc) => self.decode_cavlc(rbsp, complete, &mut cursor.addr, cavlc),
			Entropy::Cabac(cabac) => self.decode_cabac(rbsp, complete, &mut cursor.addr, cabac),
		};
		cursor.qp = self.qp;
		cursor.last_qp_delta = self.last_qp_delta;
		result
	}

	/// CAVLC slice data (7.3.4).
	fn decode_cavlc(
		&mut self,
		rbsp: &[u8],
		complete: bool,
		addr: &mut usize,
		state: &mut Cavlc,
	) -> Result<Progress, Error> {
		let total = self.mbs.width * self.height;
		let inter = self.kind != SliceType::I;
		let mut mb = Mb::new();
		loop {
			// Past the picture's last macroblock, only its stop bit is checked before the picture
			// goes out; whatever follows it is checked once the slice ends.
			if *addr == total {
				return Ok(match state.stop_follows(rbsp, complete)? {
					Some(()) => Progress::Done,
					None => Progress::More,
				});
			}
			if state.check {
				match state.more_data(rbsp, complete)? {
					None => return Ok(Progress::More),
					Some(false) => return Ok(Progress::Done),
					Some(true) => state.check = false,
				}
			}
			let mut r = BitReader::new(rbsp)?;
			r.skip_bits(state.pos)?;
			// Until the slice is whole, a failed read may have run past the data so far, or
			// matched no code against the zeros a peek reads there, so it waits for more.
			if inter && state.run {
				let run = match r.read_ue() {
					Ok(run) => run as usize,
					Err(_) if !complete => return Ok(Progress::More),
					Err(err) => return Err(err),
				};
				if run > total - *addr {
					return Err(Error::Range);
				}
				for _ in 0..run {
					self.skip(*addr)?;
					*addr += 1;
				}
				state.advance(r.position(), false, run > 0);
				continue;
			}
			let around = self.around(*addr);
			let ctx = self.context(&around);
			match macroblock::parse(&mut r, &ctx, &mut mb) {
				Ok(()) => {}
				Err(_) if !complete => return Ok(Progress::More),
				Err(err) => return Err(err),
			}
			self.reconstruct(&around, &mb)?;
			*addr += 1;
			state.advance(r.position(), true, true);
		}
	}

	/// CABAC slice data (7.3.4).
	fn decode_cabac(
		&mut self,
		rbsp: &[u8],
		complete: bool,
		addr: &mut usize,
		state: &mut Cabac,
	) -> Result<Progress, Error> {
		let total = self.mbs.width * self.height;
		let mut e = match state.engine.take() {
			Some(saved) => Engine::resume(rbsp, saved),
			None => {
				// cabac_alignment_one_bit, then the 9 bits of codIOffset, which the engine must
				// not start on zeros standing in for bits yet to arrive.
				let at = state.header_bits.div_ceil(8);
				if !complete && rbsp.len() < at + 2 {
					return Ok(Progress::More);
				}
				for bit in state.header_bits..8 * at {
					let byte = rbsp.get(bit / 8).ok_or(Error::Eof)?;
					if byte & (0x80 >> (bit % 8)) == 0 {
						return Err(Error::Range);
					}
				}
				Engine::new(rbsp, at, state.column, self.qp, self.transform_8x8)?
			}
		};
		let mut mb = Mb::new();
		loop {
			if *addr >= total {
				return Err(Error::Range);
			}
			let saved = (!complete).then(|| e.save());
			let attempt = self.attempt_cabac(&mut e, *addr, &mut mb);
			// The engine reads zeros past the data, so an attempt that consumed more bits than
			// have arrived waits for them, as does an I_PCM macroblock's samples.
			let short = e.check_eof().is_err() || matches!(attempt, Err(Error::Eof));
			if short && let Some(saved) = saved {
				state.engine = Some(saved);
				return Ok(Progress::More);
			}
			let (around, skipped, end) = attempt?;
			e.check_eof()?;
			if skipped {
				self.skip(*addr)?;
			} else {
				self.reconstruct(&around, &mb)?;
			}
			*addr += 1;
			if end {
				state.engine = Some(e.save());
				return Ok(Progress::Done);
			}
		}
	}

	/// Parses one CABAC macroblock: `mb_skip_flag`, `macroblock_layer()` unless skipped, and
	/// `end_of_slice_flag`.
	fn attempt_cabac(&mut self, e: &mut Engine, addr: usize, mb: &mut Mb) -> Result<(Around, bool, bool), Error> {
		let around = self.around(addr);
		let skipped = match self.kind {
			SliceType::I => false,
			kind => {
				let offset = if kind == SliceType::B { 24 } else { 11 };
				let inc = [around.a, around.b]
					.into_iter()
					.filter(|n| n.is_some_and(|n| !self.mbs.skip[n]))
					.count();
				e.skip(offset, inc)
			}
		};
		if !skipped {
			self.parse_cabac(e, &around, mb)?;
		}
		Ok((around, skipped, e.terminate()))
	}

	/// The neighbours of macroblock `addr` within the slice.
	fn around(&self, addr: usize) -> Around {
		let width = self.mbs.width;
		let (x, first) = (addr % width, self.first);
		let inside = |n: Option<usize>| n.filter(|&n| n >= first);
		Around {
			addr,
			a: inside((x > 0).then(|| addr - 1)),
			b: inside(addr.checked_sub(width)),
			c: inside((x + 1 < width).then(|| addr.checked_sub(width - 1)).flatten()),
			d: inside((x > 0).then(|| addr.checked_sub(width + 1)).flatten()),
		}
	}

	/// The neighbours' coefficient counts for CAVLC parsing.
	fn context(&self, around: &Around) -> Context {
		let (left, top) = self.mbs.neighbour_totals(around.a, around.b);
		let refs = |l: usize| self.refs[l].len() as u8;
		Context {
			p: self.kind != SliceType::I,
			b: self.kind == SliceType::B,
			transform_8x8: self.transform_8x8,
			direct_8x8: self.direct_8x8,
			extended_levels: self.extended_levels,
			refs: [refs(0), refs(1)],
			left,
			top,
		}
	}

	/// Whether intra prediction may read macroblock `n` (8.3.1.2 and its kin).
	fn intra_ok(&self, n: Option<usize>) -> bool {
		n.is_some_and(|n| !self.constrained || self.pic.motion.intra[n])
	}

	/// Records what the neighbours, the deblocking filter, and later pictures need of macroblock
	/// `addr`.
	fn store(&mut self, addr: usize, mb: &Mb, qp: i32, motion: &Motion) {
		let kind = mb.kind;
		let mbs = &mut *self.mbs;
		mbs.slice[addr] = self.index;
		mbs.i_nxn[addr] = kind == Kind::INxN;
		mbs.transform_8x8[addr] = mb.transform_8x8;
		mbs.skip[addr] = kind == Kind::Skip;
		mbs.direct[addr] = kind == Kind::Direct;
		mbs.qp[addr] = if kind == Kind::Pcm { 0 } else { qp as i8 };
		mbs.total[addr] = mb.total;
		let mut coded = 0u16;
		for (blk, &t) in mb.total[..16].iter().enumerate() {
			coded |= u16::from(t > 0) << blk;
		}
		if mb.transform_8x8 {
			// Any nonzero coefficient in an 8x8 transform contributes to bS on all its edges.
			for mask in [0x0033, 0x00cc, 0x3300, 0xcc00] {
				if coded & mask != 0 {
					coded |= mask;
				}
			}
		}
		mbs.coded[addr] = coded;
		let (cbp, chroma_mode, dc_coded) = match kind {
			Kind::Pcm => (0x2f, 0, 7),
			Kind::Skip => (0, 0, 0),
			Kind::INxN | Kind::I16x16(_) => (mb.cbp, mb.chroma_mode, mb.dc_coded),
			_ => (mb.cbp, 0, mb.dc_coded),
		};
		mbs.cbp[addr] = cbp;
		mbs.chroma_mode[addr] = chroma_mode;
		mbs.dc_coded[addr] = dc_coded;
		mbs.mvd[addr] = self.mvd_ctx;
		mbs.ref_ctx[addr] = self.ref_ctx;

		let pic = &mut self.pic.motion;
		pic.intra[addr] = kind.intra();
		for l in 0..2 {
			for (out, mv) in pic.mv[addr][l].iter_mut().zip(motion.mv[l]) {
				*out = [mv[0] as i16, mv[1] as i16];
			}
			pic.ref_idx[addr][l] = motion.ref_idx[l];
			for b8 in 0..4 {
				let r = motion.ref_idx[l][b8];
				pic.refs[addr][l][b8] = if r < 0 {
					0
				} else {
					self.refs[l]
						.get(r as usize)
						.and_then(Option::as_ref)
						.map_or(0, |r| r.id)
				};
			}
		}
	}

	/// Decodes a skipped macroblock: `P_Skip` (8.4.1.1) or `B_Skip` (8.4.1.2).
	fn skip(&mut self, addr: usize) -> Result<(), Error> {
		let around = self.around(addr);
		let mut motion = Motion::new();
		if self.kind == SliceType::B {
			let mut spatial = None;
			for b8 in 0..4 {
				self.direct(&around, &mut motion, b8, &mut spatial)?;
			}
			self.predict_direct(addr, &motion, [true; 4])?;
		} else {
			let a = self.motion_at(&around, &motion, 0, -1, 0, 0);
			let b = self.motion_at(&around, &motion, 0, 0, -1, 0);
			let zero = match (a, b) {
				(None, _) | (_, None) => true,
				(Some(a), Some(b)) => (a.0 == 0 && a.1 == [0, 0]) || (b.0 == 0 && b.1 == [0, 0]),
			};
			let mv = if zero {
				[0, 0]
			} else {
				self.mvp(&around, &motion, 0, 0, 0, 4, 0, Shape::Other)
			};
			self.check_mv(mv)?;
			motion.mv[0] = [mv; 16];
			motion.ref_idx[0] = [0; 4];
			self.predict(addr, 0, 0, 4, 4, [0, -1], [mv, [0, 0]])?;
		}
		self.mvd_ctx = [[[0; 2]; 16]; 2];
		self.ref_ctx = [0; 2];
		self.last_qp_delta = 0;
		self.store(addr, &Mb::new(), self.qp, &motion);
		Ok(())
	}

	/// Predicts and reconstructs a parsed macroblock.
	fn reconstruct(&mut self, around: &Around, mb: &Mb) -> Result<(), Error> {
		let addr = around.addr;
		if mb.kind != Kind::Pcm {
			self.qp = (self.qp + mb.qp_delta + 52) % 52;
		}
		self.last_qp_delta = mb.qp_delta;
		let mut motion = Motion::new();
		match mb.kind {
			Kind::Pcm => self.pcm(addr, mb),
			Kind::INxN => self.intra_nxn(around, mb)?,
			Kind::I16x16(mode) => self.intra16x16(around, mb, mode)?,
			_ => self.inter(around, mb, &mut motion)?,
		}
		if mb.kind.intra() && mb.kind != Kind::Pcm {
			self.chroma_intra(around, mb.chroma_mode)?;
		}
		if mb.kind != Kind::Pcm {
			self.chroma_residual(addr, mb)?;
		}
		self.store(addr, mb, self.qp, &motion);
		Ok(())
	}

	/// The top-left luma sample of macroblock `addr`.
	fn origin(&self, addr: usize) -> (usize, usize) {
		(16 * (addr % self.mbs.width), 16 * (addr / self.mbs.width))
	}

	/// Copies an `I_PCM` macroblock's samples into the picture.
	fn pcm(&mut self, addr: usize, mb: &Mb) {
		let (x, y) = self.origin(addr);
		let luma = &mut self.pic.planes[0];
		for row in 0..16 {
			let at = (y + row + PAD) * luma.stride + x + PAD;
			luma.data[at..at + 16].copy_from_slice(&mb.pcm[16 * row..16 * row + 16]);
		}
		for c in 0..2 {
			let plane = &mut self.pic.planes[1 + c];
			for row in 0..8 {
				let at = (y / 2 + row + PAD) * plane.stride + x / 2 + PAD;
				let src = 256 + 64 * c + 8 * row;
				plane.data[at..at + 8].copy_from_slice(&mb.pcm[src..src + 8]);
			}
		}
	}

	/// An `I_NxN` macroblock: each block's mode, prediction, and residual in turn (8.3.1–2).
	fn intra_nxn(&mut self, around: &Around, mb: &Mb) -> Result<(), Error> {
		let addr = around.addr;
		let (x0, y0) = self.origin(addr);
		let mut modes = [2u8; 16];
		let step = if mb.transform_8x8 { 2 } else { 1 };
		let group = step * step;
		let neighbours = [around.a, around.b, around.c, around.d].map(|n| self.intra_ok(n));
		for blk in 0..16 / group {
			let at = raster(blk * group);
			let (x, y) = (at % 4, at / 4);
			// The neighbours' modes, or 2 where they have none (8.3.1.1).
			let a = if x > 0 {
				Some(Some(modes[at - 1]))
			} else {
				around.a.map(|a| self.mode_of(a, 3 + 4 * y))
			};
			let b = if y > 0 {
				Some(Some(modes[at - 4]))
			} else {
				around.b.map(|b| self.mode_of(b, 12 + x))
			};
			let predicted = intra::predicted4x4(a, b);
			let mode = match mb.rem_modes[blk] {
				-1 => predicted,
				rem if (rem as u8) < predicted => rem as u8,
				rem => rem as u8 + 1,
			};
			// Replicate an 8x8 mode so either block size can read any adjacent position.
			for row in y..y + step {
				modes[4 * row + x..4 * row + x + step].fill(mode);
			}

			let edges = Edges::block(blk * group, step, neighbours);
			let (x, y) = (x0 + 4 * x, y0 + 4 * y);
			if mb.transform_8x8 {
				intra::pred8x8(&mut self.pic.planes[0], x, y, mode, edges)?;
				self.luma_residual8x8(mb, blk, x, y)?;
			} else {
				intra::pred4x4(&mut self.pic.planes[0], x, y, mode, edges)?;
				if mb.total[at] > 0 {
					let mut d = [0; 16];
					let weights = self.scaling.list4(true, 0);
					transform::scale(&mb.luma[blk], 0, self.qp, None, weights, &mut d)?;
					add(&mut self.pic.planes[0], x, y, &d);
				}
			}
		}
		self.mbs.modes[addr] = modes;
		Ok(())
	}

	/// Intra mode of block `at` of neighbour `n`: `None` when the
	/// neighbour forces DC (inter under constrained intra prediction), 2 when it is not `I_NxN`.
	fn mode_of(&self, n: usize, at: usize) -> Option<u8> {
		if self.constrained && !self.pic.motion.intra[n] {
			None
		} else if self.mbs.i_nxn[n] {
			Some(self.mbs.modes[n][at])
		} else {
			Some(2)
		}
	}

	/// An Intra 16x16 macroblock (8.3.3, 8.5.10).
	fn intra16x16(&mut self, around: &Around, mb: &Mb, mode: u8) -> Result<(), Error> {
		let (x0, y0) = self.origin(around.addr);
		let edges = Edges {
			left: self.intra_ok(around.a),
			top: self.intra_ok(around.b),
			top_left: self.intra_ok(around.d),
			top_right: false,
		};
		intra::pred16x16(&mut self.pic.planes[0], x0, y0, mode, edges)?;
		let mut dc = [0; 16];
		let weights = self.scaling.list4(true, 0);
		transform::luma_dc(&mb.dc, self.qp, weights[0], &mut dc)?;
		for blk in 0..16 {
			let at = raster(blk);
			if dc[at] == 0 && mb.total[at] == 0 {
				continue;
			}
			let mut d = [0; 16];
			transform::scale(&mb.luma[blk], 1, self.qp, Some(dc[at]), weights, &mut d)?;
			add(&mut self.pic.planes[0], x0 + 4 * (at % 4), y0 + 4 * (at / 4), &d);
		}
		Ok(())
	}

	/// Intra chroma prediction (8.3.4).
	fn chroma_intra(&mut self, around: &Around, mode: u8) -> Result<(), Error> {
		let (x0, y0) = self.origin(around.addr);
		let edges = Edges {
			left: self.intra_ok(around.a),
			top: self.intra_ok(around.b),
			top_left: self.intra_ok(around.d),
			top_right: false,
		};
		for c in 1..3 {
			intra::pred_chroma(&mut self.pic.planes[c], x0 / 2, y0 / 2, mode, edges)?;
		}
		Ok(())
	}

	/// Both chroma residuals (8.5.11).
	fn chroma_residual(&mut self, addr: usize, mb: &Mb) -> Result<(), Error> {
		if mb.cbp >> 4 == 0 {
			return Ok(());
		}
		let (x0, y0) = self.origin(addr);
		for c in 0..2 {
			let qpc = chroma_qp((self.qp + self.chroma_qp_offset[c]).clamp(0, 51));
			let weights = self.scaling.list4(mb.kind.intra(), c + 1);
			let dc = transform::chroma_dc(&mb.chroma_dc[c], qpc, weights[0])?;
			for (blk, dc) in dc.into_iter().enumerate() {
				if dc == 0 && mb.total[16 + 4 * c + blk] == 0 {
					continue;
				}
				let mut d = [0; 16];
				transform::scale(&mb.chroma_ac[c][blk], 1, qpc, Some(dc), weights, &mut d)?;
				add(
					&mut self.pic.planes[1 + c],
					x0 / 2 + 4 * (blk % 2),
					y0 / 2 + 4 * (blk / 2),
					&d,
				);
			}
		}
		Ok(())
	}

	/// The luma residual of an inter macroblock.
	fn inter_residual(&mut self, addr: usize, mb: &Mb) -> Result<(), Error> {
		let (x0, y0) = self.origin(addr);
		if mb.transform_8x8 {
			for blk in 0..4 {
				self.luma_residual8x8(mb, blk, x0 + 8 * (blk % 2), y0 + 8 * (blk / 2))?;
			}
			return Ok(());
		}
		let weights = self.scaling.list4(false, 0);
		for blk in 0..16 {
			let at = raster(blk);
			if mb.total[at] == 0 {
				continue;
			}
			let mut d = [0; 16];
			transform::scale(&mb.luma[blk], 0, self.qp, None, weights, &mut d)?;
			add(&mut self.pic.planes[0], x0 + 4 * (at % 4), y0 + 4 * (at / 4), &d);
		}
		Ok(())
	}

	/// Adds the luma residual of 8x8 block `blk` at (`x`, `y`).
	fn luma_residual8x8(&mut self, mb: &Mb, blk: usize, x: usize, y: usize) -> Result<(), Error> {
		if mb.cbp & (1 << blk) != 0 {
			let weights = self.scaling.list8(mb.kind.intra());
			let d = transform::scale8x8(&mb.luma.as_chunks::<4>().0[blk], self.qp, weights)?;
			let plane = &mut self.pic.planes[0];
			let at = (y + PAD) * plane.stride + x + PAD;
			transform::add8x8(&d, &mut plane.data[at..], plane.stride);
		}
		Ok(())
	}
}

/// How a partition's predictor prefers one neighbour (8.4.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
	/// Partition 0 or 1 of a 16x8 macroblock.
	Wide(usize),
	/// Partition 0 or 1 of an 8x16 macroblock.
	Tall(usize),
	/// Any other.
	Other,
}

/// The motion vector range of a level, horizontal then vertical, in quarter samples (Table A-1,
/// A.3.1): [-8192, 8191.75] luma samples on both axes at levels 6 and up. Below, horizontal
/// [-2048, 2047.75] and vertical [-512, 511.75], the vertical range of levels 3.1 and up, which
/// lower levels narrow but the decoder doesn't hold them to.
pub fn mv_range(level: Level) -> [(i32, i32); 2] {
	match level {
		Level::L6 | Level::L6_1 | Level::L6_2 => [(-32768, 32767); 2],
		_ => [(-8192, 8191), (-2048, 2047)],
	}
}

/// Adds a scaled 4x4 block's inverse transform to the prediction at (`x`, `y`) of `plane`.
fn add(plane: &mut Plane, x: usize, y: usize, d: &[i32; 16]) {
	let stride = plane.stride;
	let at = (y + PAD) * stride + x + PAD;
	transform::add4x4(d, &mut plane.data[at..], stride);
}
