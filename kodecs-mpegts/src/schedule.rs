//! Lays a TS export's packets onto its PCR grid.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::time::Duration;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::PCR_INTERVAL;

/// Why the schedule cannot lay a unit onto the grid: the multiplex needs more than the export
/// allows it.
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The grid is occupied or the requested slot exceeds the supported timeline.
	#[error("cannot skip to the requested slot")]
	Skip,
	/// A transport packet is truncated, out of sync or has an invalid adaptation field.
	#[error("expected whole, aligned transport packets")]
	Packets,
	/// The mux rate would leave no room for media or exceed the supported output rate.
	#[error("unsupported multiplex rate {0} bits per second")]
	MuxRate(u64),
	/// A receiver buffer cannot accept a transport packet or drain its contents.
	#[error("invalid transport buffer on PID {0}")]
	Buffer(u16),
	/// A frame length or timestamp is out of range.
	#[error("invalid frame timing or size on PID {0}")]
	FrameRange(u16),
	/// A frame of a placed PES does not fit its decoder buffer.
	#[error("MPEG-TS PES on PID {pid} holds a {largest}-byte frame, exceeding its {size}-byte decoder buffer")]
	Frame {
		/// Elementary PID.
		pid: u16,
		/// Largest frame size in bytes.
		largest: usize,
		/// Buffer capacity in bytes.
		size: usize,
	},
	/// An access unit does not fit its decoder buffer.
	#[error(
		"MPEG-TS access unit on PID {pid} has {elementary} payload bytes ({bytes} bytes with PES headers), exceeding its {size}-byte decoder buffer"
	)]
	Unit {
		/// Elementary PID.
		pid: u16,
		/// Size excluding the PES header, in bytes.
		elementary: usize,
		/// Size including the PES header, in bytes.
		bytes: usize,
		/// Decoder buffer capacity in bytes.
		size: usize,
	},
	/// A unit missed its decode deadline at `rate`, which `delay` would have sent it ahead of.
	#[error(
		"MPEG-TS output missed a decode deadline on PID {pid} at {rate} b/s (estimated needed rate {needed} b/s); raise the delay to {delay:?}, which sends it as far ahead as its decoder buffer holds, or the multiplex rate"
	)]
	Late {
		/// Elementary PID.
		pid: u16,
		/// Configured bitrate in bits per second.
		rate: u64,
		/// Estimated bitrate needed to meet the deadline.
		needed: u128,
		/// Suggested send-ahead window.
		delay: Duration,
	},
	/// A unit missed its decode deadline at `rate`, sent as far ahead as its decoder buffer holds.
	#[error(
		"MPEG-TS output missed a decode deadline on PID {pid} at {rate} b/s (estimated needed rate {needed} b/s), sent as far ahead as its decoder buffer holds; raise the multiplex rate"
	)]
	Rate {
		/// Elementary PID.
		pid: u16,
		/// Configured bitrate in bits per second.
		rate: u64,
		/// Estimated bitrate needed to meet the deadline.
		needed: u128,
	},
	/// Program tables were led before the PMT PID and clock they go out with were set.
	#[error("program tables led before they were set")]
	Unset,
}

type Result<T> = std::result::Result<T, Error>;

/// Grid slots per second, so a multiplex rate in bits per second is also the per-slot
/// allowance in [`PACKET`] units.
const SLOTS_PER_SECOND: u64 = (Duration::from_secs(1).as_nanos() / PCR_INTERVAL.as_nanos()) as u64;
const _: () = assert!(
	Duration::from_secs(1)
		.as_nanos()
		.is_multiple_of(PCR_INTERVAL.as_nanos())
);
/// How often the grid repeats the program tables on its own ([`Schedule::repeat`]): a fifth of
/// the 500 ms within which TR 101 290 wants each PAT and PMT section, so neither a busy slot
/// nor a lull in the copies the media leads stretches the gap past it.
const TABLE_REPEAT: Duration = Duration::from_millis(100);
/// [`TABLE_REPEAT`] in grid slots.
const REPEAT_SLOTS: u128 = TABLE_REPEAT.as_nanos() / PCR_INTERVAL.as_nanos();
const _: () = assert!(TABLE_REPEAT.as_nanos().is_multiple_of(PCR_INTERVAL.as_nanos()));
/// One packet in bits per second of slots: `rate` bits per second fills slot `index` up to
/// `index * rate / PACKET` packets since the start of the timeline, so no slot rounds on
/// its own.
pub const PACKET: u64 = crate::PACKET_SIZE as u64 * 8 * SLOTS_PER_SECOND;
/// Maximum output bitrate supported by the multiplex scheduler.
pub const MAX_MUX_RATE: u64 = 1_000_000_000;

fn check_rate(rate: Option<u64>) -> Result<()> {
	if let Some(rate) = rate
		&& !(PACKET + 1..=MAX_MUX_RATE).contains(&rate)
	{
		return Err(Error::MuxRate(rate));
	}
	Ok(())
}

fn aligned(packets: &[u8]) -> Result<()> {
	let (packets, tail) = packets.as_chunks::<{ crate::PACKET_SIZE }>();
	if !tail.is_empty() || packets.iter().any(|p| p[0] != 0x47 || !crate::adaptation_valid(p)) {
		return Err(Error::Packets);
	}
	Ok(())
}

/// The most of a packet a decoder buffer can receive: everything after its 4-byte header.
pub const PAYLOAD: usize = crate::PACKET_SIZE - 4;
/// How many empty slots to lay at most before the next packets: one second's worth. Past
/// this the media had an outage rather than a coarse cadence, and a dense clock history for
/// a span that carried no bytes only stalls anything pacing on the asserted values.
const BACKFILL: u128 = 40;
/// The longest a transport buffer may go without emptying (ISO 13818-1 2.4.2.3).
const TB_EMPTY: Duration = Duration::from_secs(1);
/// How many slots after the one its first program tables finish in a timeline that
/// [opens](Schedule::open) holds what a reader places on the program clock. The reader learns
/// the clock PID from the PMT, so it times nothing by the PCR opening their slot; the next
/// slot's PCR is the first it reads, and the one after closes the first interval, which it
/// needs to place a section or whole PES.
const OPENING: u128 = 2;
/// One tick of the system clock, in whole nanoseconds rounded up.
const TICK: i128 = 1_000_000_000_u128.div_ceil(SYSTEM_CLOCK) as i128;
/// The system clock in Hz, the unit of a PCR.
const SYSTEM_CLOCK: u128 = 27_000_000;
/// A PCR wraps at 2^33 ticks of 90 kHz, each 300 ticks of the system clock.
const PCR_WRAP: u128 = (1 << 33) * 300;

/// The grid slot a unit whose last byte has to arrive by `nanos` must be sent by: the
/// slot's bytes are timed up to its boundary.
#[expect(clippy::arithmetic_side_effects, reason = "the PCR interval is a positive constant")]
pub fn slot(nanos: u128) -> u128 {
	nanos / PCR_INTERVAL.as_nanos()
}

/// How many slots ahead of its due slot a unit on a PID with `buffer` may go out, within a
/// `window` of slots: as far as its decoder buffer reaches, or only the slot before its own
/// where no decoder buffer bounds it.
pub fn ahead(buffer: Option<&Buffer>, window: u128) -> u128 {
	match buffer {
		Some(buffer) if buffer.size.is_some() => window.min(slot(buffer.reach.as_nanos())),
		_ => 1,
	}
}

/// One slot in system clock ticks.
const SLOT_TICKS: u128 = PCR_INTERVAL.as_nanos() * SYSTEM_CLOCK / 1_000_000_000;

/// The PCR, in system clock ticks, that opens slot `index`: one slot behind its boundary,
/// so the slot's bytes are timed up to that boundary. It backs off through the 33-bit wrap
/// rather than saturating, since the wire field is a circular clock.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "the slot is reduced to one PCR period before scaling"
)]
fn grid_pcr(index: u128) -> u128 {
	(index % PCR_WRAP * SLOT_TICKS + PCR_WRAP - SLOT_TICKS) % PCR_WRAP
}

/// One packet in bits.
const BITS: u128 = crate::PACKET_SIZE as u128 * 8;

/// A multiplex rate and where its packets count from.
///
/// A rate laid from the start of the timeline, or after unpadded slots, counts from slot zero, so
/// how many packets a slot carries and the PCR it opens with are functions of the slot alone and
/// every exporter of a broadcast lays them alike. A rate that takes over from another counts on
/// from where that one's last byte ends, so every byte keeps one clock across the change and each
/// PCR stays the time of its reference byte: counted from slot zero instead, the new rate's lattice
/// would start its first slot up to a packet off the old one's. Exporters then lay slots alike
/// only when they saw the same rate history: one that joins after the change counts from slot
/// zero, at a different packet phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
	/// In bits per second.
	rate: u64,
	/// The first slot laid at the rate.
	from: u128,
	/// When that slot's first byte goes out, in nanoseconds on the media timeline.
	at: u128,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "the grid spans Duration nanoseconds and a positive rate at most MAX_MUX_RATE, scaled in u128"
)]
impl Pace {
	/// Multiplex rate in bits per second.
	pub fn rate(&self) -> u64 {
		self.rate
	}
	/// `rate` counted from the start of the timeline.
	fn new(rate: u64) -> Self {
		Self { rate, from: 0, at: 0 }
	}

	/// `rate` taking over from this one at slot `from`, its first byte where this one's last ends.
	fn then(self, rate: u64, from: u128) -> Self {
		Self {
			rate,
			from,
			at: self.opens(from),
		}
	}

	/// How many packets the rate carries from [`Self::from`] up to slot `index`'s boundary.
	fn before(&self, index: u128) -> u128 {
		match index.checked_sub(self.from) {
			None | Some(0) => 0,
			Some(_) => (index * PCR_INTERVAL.as_nanos() - self.at) * u128::from(self.rate) / (BITS * 1_000_000_000),
		}
	}

	/// When the rate's `packet`th packet from [`Self::from`] starts, in nanoseconds.
	fn time(&self, packet: u128) -> u128 {
		self.at + packet * BITS * 1_000_000_000 / u128::from(self.rate)
	}

	/// The first of the rate's packets from [`Self::from`] that starts at or after `time`, in
	/// nanoseconds: the inverse of [`Self::time`].
	fn packet_at(&self, time: u128) -> u128 {
		(time.saturating_sub(self.at) * u128::from(self.rate)).div_ceil(BITS * 1_000_000_000)
	}

	/// When slot `index`'s first byte goes out, before backing off one slot like its PCR.
	pub fn opens(&self, index: u128) -> u128 {
		self.time(self.before(index.min(slot(Duration::MAX.as_nanos()))))
	}

	/// An offset that keeps slot `index`'s byte-timed start at or after its settlement: its first
	/// byte trails its boundary by less than a packet at the rate, or for the first slot, by less
	/// than one at the rate it took over from.
	pub fn hold(&self, index: u128) -> u128 {
		let packet = (BITS * 1_000_000_000).div_ceil(u128::from(self.rate));
		match index == self.from {
			true => packet.max((self.from * PCR_INTERVAL.as_nanos()).saturating_sub(self.at)),
			false => packet,
		}
	}

	/// The PCR that opens slot `index` marks [`crate::PCR_OFFSET`], one slot behind like
	/// [`grid_pcr`], in one rounding from the exact packet time.
	fn pcr(&self, index: u128) -> u128 {
		let rate = u128::from(self.rate);
		// The system clock is 27 ticks a microsecond.
		let bits = self.before(index) * BITS + u128::from(crate::PCR_OFFSET) * 8;
		let nanos = self.at * rate + bits * 1_000_000_000;
		let at = (nanos / 1_000 * 27 + nanos % 1_000 * 27 / 1_000) / rate;
		(at % PCR_WRAP + PCR_WRAP - SLOT_TICKS) % PCR_WRAP
	}
}
const _: () = assert!(SYSTEM_CLOCK * 1_000 == 27 * 1_000_000_000);

/// A PID's buffers in a receiver, as the schedule respects them (ISO 13818-1 2.4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
	/// How fast the receiver's transport buffer drains whole packets, Rx, in bits per second.
	pub rate: u64,
	/// For video, how fast MB passes payload on into EB, Rbx, in bits per second (ISO
	/// 13818-1 2.14.3.1). `None` where the transport buffer feeds the decoder buffer directly.
	pub leak: Option<u64>,
	/// The decoder buffer (EB for video, B for audio) in bytes, which a unit fills from its
	/// first packet until it decodes. `None` bounds nothing, so the PID's units go out only
	/// in the slot before their own.
	pub size: Option<usize>,
	/// The transport buffer in bytes: 512 (ISO 13818-1 2.4.2.3), 480 for teletext (ETSI EN
	/// 300 472 5).
	pub transport: usize,
	/// How far ahead of its decode time the decoder buffer holds a unit: its size over the
	/// rate it fills at. Sending further ahead only adds latency.
	pub reach: Duration,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "fixed packet lengths and bounded slot times are widened before scaling by a positive leak rate"
)]
impl Buffer {
	/// The program tables' (ISO 13818-1 2.4.2.3, Rxsys).
	pub const SYSTEM: Self = Self {
		rate: 1_000_000,
		leak: None,
		size: None,
		transport: 512,
		reach: Duration::ZERO,
	};

	/// How long the receiver takes to pass one packet on into the decoder buffer: through the
	/// transport buffer at Rx and, for video, its payload through MB at Rbx, which overlap.
	pub fn drain(&self) -> Duration {
		let through = |bytes: usize, rate: u64| Duration::from_nanos(bytes as u64 * 8_000_000_000 / rate.max(1));
		let transport = through(crate::PACKET_SIZE, self.rate);
		self.leak
			.map_or(transport, |leak| transport.max(through(PAYLOAD, leak)))
	}

	/// The media packets slot `index` may carry on the PID unpadded: what its transport buffer
	/// passes on at Rx, less the slot's `clock` packet when it rides the PID, and for video no
	/// more payload than MB passes on at Rbx. Both count from the start of the timeline, so
	/// no slot rounds on its own. At least one, or a PID too slow for both the clock packet and
	/// one of its own would never finish a unit.
	fn per_slot(&self, index: u128, clock: bool) -> usize {
		let through = |rate: u64, bytes: usize| {
			// Only the change in the fractional part depends on the slot index.
			let denominator = bytes as u128 * 8_000_000_000;
			let per = u128::from(rate) * PCR_INTERVAL.as_nanos();
			let before = |index: u128| (index % denominator) * (per % denominator) % denominator;
			(before(index) + per) / denominator
		};
		let packets = through(self.rate, crate::PACKET_SIZE).saturating_sub(u128::from(clock));
		let packets = self.leak.map_or(packets, |leak| packets.min(through(leak, PAYLOAD)));
		packets.max(1) as usize
	}
}

/// Bsys in bytes: the main buffer TBsys passes the program's system packets on into (ISO
/// 13818-1 2.4.2.3).
const BSYS: u128 = 1536;

/// Rsys, how fast a receiver removes system data from Bsys at multiplex `rate`, in bits per
/// second (ISO 13818-1 2.4.2.3, equation 2-7).
fn system_rate(rate: u64) -> u128 {
	(u128::from(rate) / 500).max(80_000)
}

/// The last transport arrival and the decoder removal, in nanoseconds.
#[derive(Clone, Copy)]
pub struct Timing {
	/// When the last packet must enter the transport buffer.
	pub by: u128,
	/// When the decoder removes this unit.
	pub decode: u128,
}

/// The program tables as they stand ([`Schedule::set_psi`]), which each unit of them lays when
/// it begins to go out.
#[derive(Clone, PartialEq, Eq)]
pub struct Psi {
	/// The PAT and PMT packets.
	pub packets: Vec<u8>,
	/// The same tables flagging a break, for the first unit of them to go out after a switch to
	/// another identity.
	pub flagged: Option<Vec<u8>>,
	/// The PID every slot's clock rides once they have gone out.
	pub clock: u16,
}

/// An SI table's PID and table ID.
pub type SiKey = (u16, u8);

/// An SI table as it stands, which the grid repeats on its PID ([`Schedule::set_si`]).
#[derive(Clone, PartialEq, Eq)]
pub struct Si {
	/// Its sections' packets, unflagged.
	pub packets: Vec<u8>,
	/// How often the media lead a copy: half its limit.
	pub period: Duration,
}

/// The header that tells a section of one version of an SI table: through its last section
/// number, which covers its table ID, extension, version and section number.
fn head(section: &[u8]) -> &[u8] {
	section.get(..8).unwrap_or(section)
}

/// One version of an SI table: its sections' packets, unflagged, and each section's
/// [`head`], which tells a copy of it going out.
#[derive(Default)]
struct SiVersion {
	packets: Vec<u8>,
	heads: FxHashSet<Vec<u8>>,
}

impl SiVersion {
	fn new(packets: Vec<u8>) -> Self {
		let heads = packets
			.as_chunks::<{ crate::PACKET_SIZE }>()
			.0
			.iter()
			.filter(|packet| packet[1] & 0x40 != 0)
			.map(|packet| head(section(packet)).to_vec())
			.filter(|head| !head.is_empty())
			.collect();
		Self { packets, heads }
	}

	/// Whether `section` begins one of its sections.
	fn begins(&self, section: &[u8]) -> bool {
		self.heads.contains(head(section))
	}

	/// The heads of its sections that `prior` lacks, which go out only once it is in force: a
	/// revision of one sub-table leaves the others' as they were. A version differing from
	/// `prior` in no head differs nowhere a reader looks, so any of its heads tells it.
	fn fresh(&self, prior: Option<&SiVersion>) -> FxHashSet<Vec<u8>> {
		let fresh: FxHashSet<Vec<u8>> = self
			.heads
			.iter()
			.filter(|head| prior.is_none_or(|prior| !prior.heads.contains(*head)))
			.cloned()
			.collect();
		match fresh.is_empty() {
			true => self.heads.clone(),
			false => fresh,
		}
	}
}

/// Where one SI table stands on the wire ([`Schedule::set_si`]).
enum SiState {
	/// No copy of the version as it stands, `next`, has gone out ahead of the media it was
	/// muxed with, so the grid repeats none: a copy would announce it early. Copies of the
	/// version set before it, `prior`, may still be on their way. A section with one of the
	/// `fresh` heads is a copy of `next`.
	Pending {
		next: SiVersion,
		prior: Option<SiVersion>,
		fresh: FxHashSet<Vec<u8>>,
	},
	/// The version in force, which the grid repeats, and the slot its last copy went out in.
	Heard { wire: SiVersion, heard: u128 },
	/// The grid repeats the version in force until the copy of revision `next` that the media
	/// lead goes out: a section with one of the `fresh` heads.
	Revising {
		wire: SiVersion,
		heard: u128,
		next: SiVersion,
		fresh: FxHashSet<Vec<u8>>,
	},
}

impl SiState {
	/// Staged to put `next` in force once a copy of it goes out after `prior`.
	fn pending(next: SiVersion, prior: Option<SiVersion>) -> Self {
		let fresh = next.fresh(prior.as_ref());
		Self::Pending { next, prior, fresh }
	}

	/// `next` revising `wire`, in force since slot `heard`.
	fn revising(wire: SiVersion, heard: u128, next: SiVersion) -> Self {
		let fresh = next.fresh(Some(&wire));
		Self::Revising {
			wire,
			heard,
			next,
			fresh,
		}
	}

	/// Whether `section` begins a copy of a revision still to go out.
	fn revises(&self, section: &[u8]) -> bool {
		match self {
			Self::Pending { fresh, .. } | Self::Revising { fresh, .. } => fresh.contains(head(section)),
			Self::Heard { .. } => false,
		}
	}
}

impl Default for SiState {
	fn default() -> Self {
		Self::pending(SiVersion::default(), None)
	}
}

/// The grid's state for one SI table ([`Schedule::set_si`]).
struct SiRepeat {
	/// How often the media lead a copy: half its limit.
	period: Duration,
	state: SiState,
}

impl SiRepeat {
	/// The slots after the last copy the grid adds one: half a period past the media's cadence,
	/// so copies the media lead on time need none, and a quarter of the limit short of it, which
	/// a copy takes far less to go out in.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "repetition periods and slot boundaries are counted in u128 nanoseconds"
	)]
	fn after(&self) -> u128 {
		(self.period.as_nanos() * 3 / 2 / PCR_INTERVAL.as_nanos()).max(1)
	}

	/// The version as last set.
	fn latest(&self) -> &SiVersion {
		match &self.state {
			SiState::Heard { wire, .. } => wire,
			SiState::Pending { next, .. } | SiState::Revising { next, .. } => next,
		}
	}

	/// The version in force on the wire and the slot its last copy went out in.
	fn wire(&self) -> Option<(&SiVersion, u128)> {
		match &self.state {
			SiState::Pending { .. } => None,
			SiState::Heard { wire, heard } | SiState::Revising { wire, heard, .. } => Some((wire, *heard)),
		}
	}

	/// Whether `section` begins a copy of this table, in force or as revised.
	fn begins(&self, section: &[u8]) -> bool {
		self.latest().begins(section) || self.wire().is_some_and(|(wire, _)| wire.begins(section))
	}

	/// Set the table as `packets` state it, a revision of the version in force once any went out.
	fn set(&mut self, packets: Vec<u8>) {
		if self.latest().packets == packets {
			return;
		}
		let next = SiVersion::new(packets);
		self.state = match std::mem::take(&mut self.state) {
			SiState::Pending { next: prior, .. } => SiState::pending(next, Some(prior)),
			SiState::Heard { wire, heard } | SiState::Revising { wire, heard, .. } if wire.packets == next.packets => {
				SiState::Heard { wire, heard }
			}
			SiState::Heard { wire, heard } | SiState::Revising { wire, heard, .. } => {
				SiState::revising(wire, heard, next)
			}
		};
	}

	/// Note a copy whose section begins with `section` laid in slot `index`. Returns whether it
	/// puts a revision in force.
	fn hear(&mut self, index: u128, section: &[u8]) -> bool {
		let (state, revised) = match std::mem::take(&mut self.state) {
			SiState::Pending { next, fresh, .. } | SiState::Revising { next, fresh, .. }
				if fresh.contains(head(section)) =>
			{
				(
					SiState::Heard {
						wire: next,
						heard: index,
					},
					true,
				)
			}
			SiState::Pending {
				next,
				prior: Some(prior),
				..
			} if prior.begins(section) => (SiState::revising(prior, index, next), false),
			SiState::Heard { wire, heard } if wire.begins(section) => (
				SiState::Heard {
					wire,
					heard: heard.max(index),
				},
				false,
			),
			SiState::Revising {
				wire,
				heard,
				next,
				fresh,
			} if wire.begins(section) => (
				SiState::Revising {
					wire,
					heard: heard.max(index),
					next,
					fresh,
				},
				false,
			),
			state => (state, false),
		};
		self.state = state;
		revised
	}
}

/// Program tables to go out ahead of the next unit pushed ([`Schedule::lead`]).
pub struct Tables {
	/// The multiplex rate from the slot after the one they finish in.
	pub rate: Option<u64>,
	/// The PIDs they list that the tables before them did not. Their units wait for them, and
	/// so does the unit they lead.
	pub added: Vec<u16>,
}

/// One access unit's packets, with the tables muxed ahead of it, still to go out.
struct Unit<T> {
	/// Counts up with each unit pushed.
	seq: u64,
	/// The elementary stream it carries, whose buffers bound it.
	pid: u16,
	/// The coarse deadline used by release windows and unpadded admission.
	due: u128,
	timing: Timing,
	/// The slot after the unit pushed before it, which it may go out from even without a
	/// window: nothing pushed later can be due sooner.
	start: u128,
	packets: Vec<u8>,
	/// Packets already laid out.
	sent: usize,
	keyframe: bool,
	/// It was pushed after its due slot went out, so it goes out as soon as it can.
	late: bool,
	/// The first byte's placement in nanoseconds and payload prefix (the section pointer field).
	/// It keeps no deadline of ours: it goes out as soon after as the buffers let it.
	place: Option<(u128, usize)>,
	/// Its bytes in the PID's decoder buffer, until it decodes.
	held: usize,
	/// The decode time and bytes of each frame of a PES that packs several, which leave the
	/// decoder buffer one by one; empty for a PES of one frame, which leaves at once.
	frames: Vec<(u128, usize)>,
	/// The packets it carries into TBsys, one run per PID.
	runs: Vec<Run>,
	/// For a unit of program tables, what they put in force and the PIDs they hold back.
	tables: Option<Program>,
	/// For a copy of the tables in force that the grid repeats ([`Schedule::repeat`]), the
	/// [`Schedule::set_psi`] it lays: no access unit, and nothing to put in force.
	repeat: Option<u64>,
	/// For a copy of an SI table the grid repeats ([`Schedule::repeat_si`]), the table's key.
	si: Option<SiKey>,
	/// The payload of the frames it carries, counted once it has gone out.
	completions: Vec<T>,
}

/// What a unit of program tables puts in force once it has gone out ([`Tables`]).
struct Program {
	clock: u16,
	rate: Option<u64>,
	holds: Vec<u16>,
	/// The PID of the unit they lead, which they go out as far ahead of as it may.
	leads: u16,
	/// The [`Schedule::set_psi`] they lay, counted from the first.
	laid: u64,
	/// They lay the tables flagging a break ([`Psi::flagged`]).
	flags: bool,
}

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "sent advances only through whole queued packets and frame removals partition the elementary payload"
)]
impl<T> Unit<T> {
	fn count(&self) -> usize {
		self.packets.len() / crate::PACKET_SIZE
	}

	/// A repeat not yet begun, which goes out in whichever slot is laid next and so keeps no
	/// slot going on its own.
	fn idle(&self) -> bool {
		(self.repeat.is_some() || self.si.is_some()) && self.sent == 0
	}

	/// An access unit, not a copy of tables the grid or the media lead.
	fn is_media(&self) -> bool {
		!self.is_tables() && self.si.is_none()
	}

	/// Whether a section on `pid` that `begins` is still to go out ahead of the access unit it
	/// carries, where the media lead a copy of an SI table.
	fn leads(&self, pid: u16, begins: impl Fn(&[u8]) -> bool) -> bool {
		self.packets.as_chunks::<{ crate::PACKET_SIZE }>().0[self.sent..]
			.iter()
			.take_while(|packet| self::pid(*packet) != self.pid)
			.any(|packet| self::pid(packet) == pid && packet[1] & 0x40 != 0 && begins(section(packet)))
	}

	/// Whether its next packet on `pid` continues a section begun on the wire.
	fn open_on(&self, pid: u16) -> bool {
		self.sent > 0
			&& self.packets.as_chunks::<{ crate::PACKET_SIZE }>().0[self.sent..]
				.iter()
				.find(|packet| self::pid(*packet) == pid)
				.is_some_and(|packet| packet[1] & 0x40 == 0)
	}

	/// For a copy of the tables as some [`Schedule::set_psi`] stated them, unflagged, which one.
	fn version(&self) -> Option<u64> {
		self.repeat.or(self
			.tables
			.as_ref()
			.filter(|program| !program.flags)
			.map(|program| program.laid))
	}

	/// When its last bytes leave the decoder buffer.
	fn last_decode(&self) -> u128 {
		self.frames.last().map_or(self.timing.decode, |&(decode, _)| decode)
	}

	/// When the decoder removes the frame that packet `index` starts in: a frame needs only its
	/// own bytes in the decoder buffer when it decodes, so a PES that packs several frames is not
	/// due whole by its first frame's decode time.
	fn decode_at(&self, index: usize) -> u128 {
		if self.frames.is_empty() {
			return self.timing.decode;
		}
		let before: usize = self
			.packets
			.as_chunks::<{ crate::PACKET_SIZE }>()
			.0
			.iter()
			.take(index)
			.filter(|packet| pid(*packet) == self.pid)
			.map(|packet| payload(packet).len())
			.sum();
		let mut end = 0;
		for &(decode, bytes) in &self.frames {
			end += bytes;
			if before < end {
				return decode;
			}
		}
		self.last_decode()
	}

	/// When packet `index` has to be in the transport buffer: [`Self::timing`]'s `by`, moved on
	/// by how much later its frame decodes than the first.
	fn by_at(&self, index: usize) -> u128 {
		self.timing.by + (self.decode_at(index) - self.timing.decode)
	}

	/// When each of its frames leaves the decoder buffer, with the bytes it takes: all it
	/// holds, for a unit of one frame.
	fn frames(&self) -> impl Iterator<Item = (u128, usize)> + '_ {
		let single = self.frames.is_empty().then_some((self.timing.decode, usize::MAX));
		self.frames.iter().copied().chain(single)
	}

	/// What it leaves in the decoder buffer once sent: each frame's PID, decode time and
	/// bytes, of the bytes it holds, which the frames decoded already have taken first.
	fn leaving(&self) -> Vec<(u16, u128, usize)> {
		let mut held = self.held;
		let mut out: Vec<_> = self.frames().collect();
		for (_, bytes) in out.iter_mut().rev() {
			*bytes = (*bytes).min(held);
			held -= *bytes;
		}
		out.into_iter()
			.filter(|&(_, bytes)| bytes > 0)
			.map(|(decode, bytes)| (self.pid, decode, bytes))
			.collect()
	}

	fn remaining(&self) -> usize {
		self.count() - self.sent
	}

	/// A copy of the program tables, led by the media or repeated by the grid.
	fn is_tables(&self) -> bool {
		self.tables.is_some() || self.repeat.is_some()
	}

	fn pid_at(&self, packet: usize) -> u16 {
		pid(&self.packets[packet * crate::PACKET_SIZE..])
	}

	/// How many of the packets in `range` are on `pid`.
	fn packets_on(&self, range: std::ops::Range<usize>, pid: u16) -> usize {
		range.filter(|&k| self.pid_at(k) == pid).count()
	}
}

/// The packets one unit carries into TBsys on one PID: the tables they hold, and where in the
/// unit each packet sits.
struct Run {
	pid: u16,
	table: Vec<u8>,
	at: Vec<usize>,
}

impl Run {
	/// How many of its packets have gone out of a unit that has sent `sent`.
	fn sent(&self, sent: usize) -> usize {
		self.at.partition_point(|&k| k < sent)
	}
}

/// Whether unit `i`'s next table packet must wait. One unit's tables go out at a time, so a
/// section spanning packets reassembles, and none overtakes a different table muxed ahead of
/// it on a PID it also carries, so a changed version follows the one it replaces. A copy of
/// the same tables may go first, as its unit may be due sooner. The unit going out is never
/// held back, nor, while none is, the first holding tables.
fn held_back<T>(units: &VecDeque<Unit<T>>, i: usize) -> bool {
	// Tables begun finish, whatever a revision restated ahead of them since.
	if units[i].runs.iter().any(|run| run.sent(units[i].sent) > 0) {
		return false;
	}
	units.iter().enumerate().any(|(j, unit)| {
		let mut pending = unit
			.runs
			.iter()
			.filter(|run| run.sent(unit.sent) < run.at.len())
			.peekable();
		if j == i || pending.peek().is_none() {
			return false;
		}
		unit.runs.iter().any(|run| run.sent(unit.sent) > 0)
			|| (j < i
				&& pending.any(|run| {
					units[i]
						.runs
						.iter()
						.any(|own| own.pid == run.pid && own.table != run.table)
				}))
	})
}

/// The section a packet starting one carries, from its pointer field on.
fn section(packet: &crate::TsPacket) -> &[u8] {
	let payload = payload(packet);
	payload
		.first()
		.and_then(|&pointer| payload.get(1 + usize::from(pointer)..))
		.unwrap_or_default()
}

#[expect(
	clippy::indexing_slicing,
	reason = "only aligned runs and whole clock packets supply a PID"
)]
fn pid(packet: &[u8]) -> u16 {
	u16::from(packet[1] & 0x1f) << 8 | u16::from(packet[2])
}

fn payload(packet: &[u8]) -> &[u8] {
	let [_, _, _, flags, len, ..] = packet else {
		return &[];
	};
	if flags & 0x10 == 0 {
		return &[];
	}
	let start = if flags & 0x20 != 0 { 5 + usize::from(*len) } else { 4 };
	packet.get(start..).unwrap_or_default()
}

/// The bytes of a packet that the multiplex buffer passes into the elementary buffer.
fn elementary(packet: &[u8]) -> &[u8] {
	let body = payload(packet);
	if let [_, flags, ..] = packet
		&& flags & 0x40 != 0
		&& let [0, 0, 1, _, _, _, _, _, len, rest @ ..] = body
	{
		return rest.get(usize::from(*len)..).unwrap_or_default();
	}
	body
}

/// A PCR of `ticks` as an adaptation field carries it: the 33-bit base, six reserved bits,
/// all ones as ISO 13818-1 requires, and the 9-bit extension.
pub fn pcr_field(ticks: u64) -> [u8; 6] {
	let (base, extension) = ((ticks / 300) & ((1 << 33) - 1), ticks % 300);
	[
		(base >> 25) as u8,
		(base >> 17) as u8,
		(base >> 9) as u8,
		(base >> 1) as u8,
		((base as u8) << 7) | 0x7e | (extension >> 8) as u8,
		extension as u8,
	]
}

/// `packets`, the rest of a PES on one PID, rewritten so the first carries the PCR `ticks` in
/// its adaptation field: the payload moves on by the field's bytes, into the stuffing of the
/// last packet or one more packet. `None` unless every packet is the PID's with payload, and
/// its adaptation field, if any, carries nothing but flags and stuffing, as the export
/// writes them.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "payload positions follow complete 188-byte packets, with space reserved for flags and PCR before taking bytes"
)]
fn with_pcr(packets: &[u8], ticks: u64) -> Option<Vec<u8>> {
	let packets = packets.as_chunks::<{ crate::PACKET_SIZE }>().0;
	let first = packets.first()?;
	let mut body = Vec::with_capacity(packets.len() * PAYLOAD);
	let mut flags = Vec::with_capacity(packets.len());
	for (index, packet) in packets.iter().enumerate() {
		if pid(packet) != pid(first) || packet[3] & 0x10 == 0 {
			return None;
		}
		// Only the PES's first packet may start it, and only the flags byte's random access
		// and discontinuity indicators may be set.
		if index != 0 && packet[1] & 0x40 != 0 {
			return None;
		}
		let field = if packet[3] & 0x20 != 0 {
			Some(packet.get(5..5 + usize::from(packet[4]))?)
		} else {
			None
		};
		let flag = field.and_then(|field| field.first().copied()).unwrap_or(0);
		if flag & !0xc0 != 0 {
			return None;
		}
		flags.push(flag);
		body.extend_from_slice(payload(packet));
	}
	if body.is_empty() {
		return None;
	}
	let mut out = Vec::with_capacity((packets.len() + 1) * crate::PACKET_SIZE);
	let mut offset = 0;
	for k in 0.. {
		let start = if k == 0 { first[1] & 0x40 } else { 0 };
		let flag = flags.get(k).copied().unwrap_or(0);
		let mut field = Vec::new();
		if k == 0 {
			field.push(flag | 0x10);
			field.extend_from_slice(&pcr_field(ticks));
		} else if flag != 0 {
			field.push(flag);
		}
		let room = PAYLOAD - if field.is_empty() { 0 } else { 1 + field.len() };
		let take = room.min(body.len() - offset);
		if take < room {
			// Stuffing fills the field out to the packet's end; a field of length 0 is the
			// single byte of stuffing.
			if field.is_empty() && take + 1 < PAYLOAD {
				field.push(0);
			}
			field.resize(PAYLOAD - 1 - take, 0xff);
		}
		out.extend_from_slice(&[first[0], first[1] & !0x40 | start, first[2]]);
		match field.is_empty() && take == PAYLOAD {
			true => out.push(0x10),
			false => {
				out.push(0x30);
				out.push(field.len() as u8);
				out.extend_from_slice(&field);
			}
		}
		out.extend_from_slice(&body[offset..offset + take]);
		offset += take;
		if offset == body.len() {
			break;
		}
	}
	Some(out)
}

/// One grid slot's worth of output.
pub struct Slot<T = ()> {
	/// Slot number on the PCR grid.
	pub index: u128,
	/// The rate used to place this slot's packets, and where they count from.
	pub pace: Option<Pace>,
	/// The first PCR after skipped schedule slots declares a clock jump.
	pub discontinuity: bool,
	/// The PCR that opens the slot, in system clock ticks.
	pub pcr: u64,
	/// The media packets, in the order they were muxed.
	pub packets: Vec<u8>,
	/// How many null packets pad the slot to the multiplex rate, its clock packet included.
	pub nulls: usize,
	/// Whether a keyframe's first packet rides in the slot.
	pub keyframe: bool,
	/// The PID of each access unit whose first packet rides in the slot.
	pub units: Vec<u16>,
	/// Exact positions of the media packets in a padded slot, counting the opening clock.
	positions: Option<Vec<usize>>,
	/// The padded slot opens with a packet of the clock's PID carrying its PCR, so it needs
	/// no clock packet of its own.
	pub clocked: bool,
	/// The PID its clock rides.
	pub clock: Option<u16>,
	/// How many units of program tables finish in the slot ([`Schedule::lead`]), which go
	/// out in the order they were pushed.
	pub tables: usize,
	/// How many units of program tables begin in the slot, each laying the tables as they
	/// stood ([`Schedule::set_psi`]).
	pub begun: usize,
	/// A completed unit's position in `packets` and the frames it carries.
	completions: Vec<(usize, Vec<T>)>,
}

/// Wire packet count through each completed unit, paired with its caller data.
pub type Completions<T> = VecDeque<(usize, Vec<T>)>;

impl<T> Slot<T> {
	/// The whole slot, opening with its `clock` packet unless it is [`Self::clocked`]. Padded
	/// slots use the exact positions planned against receiver buffers. Unpadded slots use
	/// smooth weighted round-robin: each PID (the clock packet counted on its own) and the null
	/// packets take positions in proportion to their count, as evenly as they can, every PID
	/// keeping its own order.
	///
	/// A PID's packets in a run would arrive at the multiplex's full rate and overflow its
	/// 512-byte transport buffer, which drains only at its Rx (ISO 13818-1 2.4.2.3): an audio
	/// frame's few packets muxed whole, or a video PID taking most of the slot. The program
	/// tables (PAT and the PMT on `pmt_pid`) go just ahead of the first packet muxed after
	/// them, so they still lead the keyframe they were written for and a reader knows each PID
	/// before its first packet. Without a multiplex rate nothing paces them against TBsys and
	/// Bsys: unpadded output makes no system-buffer claim.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::expect_used,
		clippy::indexing_slicing,
		reason = "lane weights equal their queue lengths and positions index those same packets, including after reordering"
	)]
	pub fn layout(
		&mut self,
		clock: &crate::TsPacket,
		pmt_pid: u16,
		null: &crate::TsPacket,
	) -> (Vec<u8>, Completions<T>) {
		let packets = self.packets.as_chunks::<{ crate::PACKET_SIZE }>().0;
		let finish = |positions: &[usize], completions: Vec<(usize, Vec<T>)>| {
			let mut completions: Vec<_> = completions
				.into_iter()
				.map(|(packet, completions)| (positions[packet] + 1, completions))
				.collect();
			completions.sort_unstable_by_key(|(through, _)| *through);
			Completions::from(completions)
		};
		if let Some(positions) = &self.positions {
			let count = usize::from(!self.clocked) + packets.len() + self.nulls;
			let mut out = Vec::with_capacity(count * crate::PACKET_SIZE);
			if !self.clocked {
				out.extend_from_slice(clock);
			}
			for (&position, packet) in positions.iter().zip(packets) {
				while out.len() / crate::PACKET_SIZE < position {
					out.extend_from_slice(null);
				}
				out.extend_from_slice(packet);
			}
			while out.len() / crate::PACKET_SIZE < count {
				out.extend_from_slice(null);
			}
			return (out, finish(positions, std::mem::take(&mut self.completions)));
		}
		let mut tables = VecDeque::new();
		// Each PID's packets in mux order: the clock's PID first, then the rest as they appear.
		let mut lanes: Vec<(u16, VecDeque<usize>)> = vec![(pid(clock), VecDeque::new())];
		for (i, packet) in packets.iter().enumerate() {
			let pid = pid(packet);
			if pid == 0 || pid == pmt_pid {
				tables.push_back(i);
			} else if let Some((_, lane)) = lanes.iter_mut().find(|(p, _)| *p == pid) {
				lane.push_back(i);
			} else {
				lanes.push((pid, VecDeque::from([i])));
			}
		}

		// Every position, each lane (the nulls last) gains its weight and the one furthest
		// ahead takes it, paying back the total: over the slot each takes exactly its weight.
		// The clock takes the first.
		let mut weights: Vec<i64> = lanes
			.iter()
			.map(|(_, lane)| lane.len() as i64)
			.chain([self.nulls as i64])
			.collect();
		weights[0] += 1;
		let total: i64 = weights.iter().sum();
		let mut credit = weights.clone();
		credit[0] -= total;
		// Positions the round-robin has still to lay.
		let mut left = total - 1;

		let mut out = Vec::with_capacity((1 + packets.len() + self.nulls) * crate::PACKET_SIZE);
		let mut positions = if self.completions.is_empty() {
			Vec::new()
		} else {
			vec![0; packets.len()]
		};
		out.extend_from_slice(clock);
		loop {
			let pick = (left > 0).then(|| {
				let mut pick = 0;
				for lane in 1..credit.len() {
					if credit[lane] + weights[lane] > credit[pick] + weights[pick] {
						pick = lane;
					}
				}
				pick
			});
			// The packet the round-robin lays next, `None` for a null.
			let next = pick.map(|pick| lanes.get(pick).map(|(_, lane)| lane[0]));
			// The next table, once the next packet was muxed after it.
			let table = tables
				.front()
				.copied()
				.filter(|&table| next.is_none_or(|next| next.is_some_and(|i| table < i)));
			if let Some(table) = table {
				tables.pop_front();
				if let Some(position) = positions.get_mut(table) {
					*position = out.len() / crate::PACKET_SIZE;
				}
				out.extend_from_slice(&packets[table]);
				continue;
			}
			let Some(pick) = pick else {
				break;
			};
			for (credit, weight) in credit.iter_mut().zip(&weights) {
				*credit += weight;
			}
			credit[pick] -= total;
			left -= 1;
			let packet = match lanes.get_mut(pick) {
				Some((_, lane)) => {
					let i = lane
						.pop_front()
						.expect("a lane takes no more positions than its weight");
					if let Some(position) = positions.get_mut(i) {
						*position = out.len() / crate::PACKET_SIZE;
					}
					&packets[i]
				}
				None => null,
			};
			out.extend_from_slice(packet);
		}
		(out, finish(&positions, std::mem::take(&mut self.completions)))
	}
}

/// Packs muxed access units onto the PCR grid.
///
/// Each slot's packets go earliest deadline first across PIDs, each PID in its own order, and
/// each unit as soon as its PID's buffers in a receiver admit it. Padded output checks
/// transport occupancy and decoder removal at exact packet positions. A unit may go out as far
/// ahead of its due slot as its PID's decoder buffer reaches, within the `window`, which keeps
/// that far ahead of a heavy passage ([`ahead`]). A slot is laid once no unit still to be
/// pushed could go out in it, so a caller that pushes each unit that far ahead of its due slot
/// has the output trail the decode times by no more than the window.
///
/// With a multiplex rate each slot carries exactly what the rate allows, padded with null
/// packets, and a unit that is not complete by its exact deadline fails the export rather than
/// arrive late. Each slot's PCR marks its reference byte at the rate, so it matches
/// its byte position exactly, and how many packets a slot carries and the PCR it opens with
/// are functions of the slot and its [`Pace`]. Without a rate the stream is unpadded, its PCRs on
/// the grid, and a unit still incomplete in its due slot goes out whole there. A rate that turns
/// up mid-stream takes over from the next slot.
pub struct Schedule<T = ()> {
	/// In push order, which is each PID's decode order.
	units: VecDeque<Unit<T>>,
	/// Slots before its due slot a unit may go out at most: the export's delay.
	window: u128,
	/// The multiplex rate and where its packets count from.
	pace: Option<Pace>,
	/// Full padded slots at the current rate since one last had a spare null position: how
	/// long, with the slot being laid out, the backlog a deadline miss reports has built.
	busy_slots: u128,
	/// The next slot to lay out.
	next: Option<u128>,
	/// A sink explicitly skipped slots since the last output PCR.
	skipped: bool,
	/// The latest due slot pushed: the clock runs at least that far.
	horizon: Option<u128>,
	/// The due slot of the last unit pushed.
	last: Option<u128>,
	/// Each PID's buffers, from [`Self::set_buffer`].
	buffers: FxHashMap<u16, Buffer>,
	/// The PID every slot's clock packet rides on, from [`Self::set_clock`].
	clock: Option<u16>,
	/// The PMT's PID, which shares TBsys with the PAT, from [`Self::set_tables`].
	pmt: Option<u16>,
	/// Units sent into a decoder buffer: their PID, decode nanoseconds and bytes held.
	decoding: VecDeque<(u16, u128, usize)>,
	/// When each transport buffer's last admitted packet finishes leaving it, and when it
	/// last started filling from empty.
	transport: FxHashMap<u16, (i128, i128)>,
	/// When Bsys has removed every system byte admitted so far, and the Rsys it empties at
	/// whenever it holds one.
	system: Option<(i128, u128)>,
	/// When each video PID's MB finishes passing its last admitted payload on into EB.
	mb: FxHashMap<u16, i128>,
	/// Every source has ended, so a unit that misses its deadline is the tail going out late
	/// rather than an output that cannot keep up.
	ended: bool,
	/// The sequence number of the next unit pushed.
	seq: u64,
	/// The program tables as they stand, from [`Self::set_psi`].
	psi: Option<Psi>,
	/// How many times [`Self::set_psi`] changed the tables.
	stated: u64,
	/// The tables as they stand have yet to go out in a unit that puts them in force, so the
	/// grid repeats none: a copy would announce them, and the clock PID they name, early.
	revising: bool,
	/// The [`TABLE_REPEAT`] period of the last copy of the tables, the grid's or one the media
	/// leads.
	repeated: Option<u128>,
	/// The [`Self::set_psi`] the last unflagged copy of the tables to go whole into Bsys lays,
	/// and when its last byte leaves Bsys: until then another copy of them adds nothing.
	held: Option<(u64, i128)>,
	/// The SI tables the grid repeats, by PID and table ID, from [`Self::set_si`].
	si: BTreeMap<SiKey, SiRepeat>,
	/// Whether the grid repeats the tables, and copies of them share its obligation, off only for
	/// a test comparing against neither.
	#[cfg(test)]
	grid: bool,
	/// Tables to go out ahead of the next unit pushed.
	lead: Option<Tables>,
	/// The timeline opens ([`Self::open`]) and its first tables are still to go out.
	opening: bool,
	/// The first slot a placed unit may go out in: [`OPENING`] slots after the one the first
	/// tables finish in, on a timeline that opens.
	clocked: u128,
	/// Packets a reader places on the program clock, held until the opening's PCR interval is
	/// out ([`Self::push_clocked`]).
	unclocked: Vec<u8>,
	/// The unit held packets last went out in, by `seq`: what is muxed after them waits until it
	/// has finished, as it rides a lane of its own.
	deferred: Option<u64>,
	/// The frames the next unit pushed carries ([`Self::bill`]).
	completions: Vec<T>,
}

impl<T> Schedule<T> {
	/// Create an unpadded schedule with the given maximum send-ahead window.
	pub fn new(window: Duration) -> Self {
		Self {
			units: VecDeque::new(),
			window: slot(window.as_nanos()),
			pace: None,
			busy_slots: 0,
			next: None,
			skipped: false,
			horizon: None,
			last: None,
			buffers: FxHashMap::default(),
			clock: None,
			pmt: None,
			decoding: VecDeque::new(),
			transport: FxHashMap::default(),
			system: None,
			mb: FxHashMap::default(),
			ended: false,
			seq: 0,
			psi: None,
			stated: 0,
			revising: false,
			repeated: None,
			held: None,
			si: BTreeMap::new(),
			#[cfg(test)]
			grid: true,
			lead: None,
			opening: false,
			clocked: 0,
			unclocked: Vec::new(),
			deferred: None,
			completions: Vec::new(),
		}
	}

	/// Open the timeline for a reader that has no program clock yet: no placed unit goes out
	/// until a PCR interval has followed the first tables, so the reader can
	/// place every one. A timeline that continues a clock the reader already has needs none.
	pub fn open(&mut self) {
		self.opening = true;
	}

	/// Whether a unit pushed now could go out before the opening's PCR interval is out, or
	/// ahead of packets still held for it.
	pub fn clocking(&self) -> bool {
		self.opening
			|| !self.unclocked.is_empty()
			|| self.deferring()
			|| self.next.is_some_and(|next| next < self.clocked)
	}

	/// Whether the unit held packets last went out in has some still to send.
	fn deferring(&self) -> bool {
		self.deferred
			.is_some_and(|seq| self.units.iter().any(|unit| unit.seq == seq))
	}

	/// Hold `packets`, which a reader places on the program clock and which ride no unit of their
	/// own, until the opening's PCR interval is out: they then go out first, as soon as they can.
	pub fn push_clocked(&mut self, packets: Vec<u8>) -> Result<()> {
		aligned(&packets)?;
		self.unclocked.extend(packets);
		Ok(())
	}

	/// Whether every source has ended, so what is queued still goes out, late if it must.
	/// A source that resumes (a same-identity return) holds its deadlines again.
	pub fn set_ended(&mut self, ended: bool) {
		self.ended = ended;
	}

	/// Whether every source has ended ([`Self::set_ended`]).
	pub fn ended(&self) -> bool {
		self.ended
	}

	/// Pad to `rate` bits per second from the next slot on, or stop padding. A rate that takes
	/// over from another once slots have gone out counts on from its last byte ([`Pace`]).
	pub fn set_rate(&mut self, rate: Option<u64>) -> Result<()> {
		check_rate(rate)?;
		self.apply_rate(rate);
		Ok(())
	}
	fn apply_rate(&mut self, rate: Option<u64>) {
		if self.rate() == rate {
			return;
		}
		self.busy_slots = 0;
		self.pace = rate.map(|rate| match (self.pace, self.next) {
			(Some(pace), Some(next)) => pace.then(rate, next),
			_ => Pace::new(rate),
		});
	}

	/// Hold the packets on `pid` to `buffer`.
	pub fn set_buffer(&mut self, pid: u16, buffer: Buffer) -> Result<()> {
		if buffer.rate == 0 || buffer.leak == Some(0) || buffer.transport < crate::PACKET_SIZE {
			return Err(Error::Buffer(pid));
		}
		let before = self.transport_buffer(pid);
		self.buffers.insert(pid, buffer);
		if self.transport_buffer(pid) != before {
			self.remap();
		}
		Ok(())
	}

	/// Hold the program tables, the PAT and the PMT on `pmt_pid`, to the one TBsys they share.
	pub fn set_tables(&mut self, pmt_pid: u16) {
		let held = self.pmt == Some(pmt_pid)
			&& [0, pmt_pid]
				.iter()
				.all(|pid| self.buffers.get(pid) == Some(&Buffer::SYSTEM));
		self.buffers.insert(0, Buffer::SYSTEM);
		self.buffers.insert(pmt_pid, Buffer::SYSTEM);
		self.pmt = Some(pmt_pid);
		if !held {
			self.remap();
		}
	}

	/// The transport buffer `pid`'s packets enter: TBsys for the reserved system PIDs (PAT,
	/// CAT, TSDT, IPMP) and the PMT, as held to [`Buffer::SYSTEM`], else its own.
	fn transport_buffer(&self, pid: u16) -> u16 {
		let system = pid <= 3 || self.pmt == Some(pid);
		match system && self.buffers.get(&pid) == Some(&Buffer::SYSTEM) {
			true => 0,
			false => pid,
		}
	}

	/// The packets of a unit carried into TBsys, one run per PID.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "runs partition the aligned packet slice and each starts at a packet boundary"
	)]
	fn runs(&self, packets: &[u8]) -> Vec<Run> {
		let mut runs: Vec<Run> = Vec::new();
		for (k, packet) in packets.as_chunks::<{ crate::PACKET_SIZE }>().0.iter().enumerate() {
			let pid = pid(packet);
			if self.transport_buffer(pid) != 0 {
				continue;
			}
			let at = match runs.iter().position(|run| run.pid == pid) {
				Some(at) => at,
				None => {
					runs.push(Run {
						pid,
						table: Vec::new(),
						at: Vec::new(),
					});
					runs.len() - 1
				}
			};
			let run = &mut runs[at];
			// The continuity counter is numbered as the packet goes out, so it tells no copy apart.
			run.table.extend_from_slice(&packet[..3]);
			run.table.push(packet[3] & 0xf0);
			run.table.extend_from_slice(&packet[4..]);
			run.at.push(k);
		}
		runs
	}

	/// Find each queued unit's TBsys runs again once the PIDs held to TBsys change.
	fn remap(&mut self) {
		let mut units = std::mem::take(&mut self.units);
		for unit in &mut units {
			unit.runs = self.runs(&unit.packets);
		}
		self.units = units;
	}

	/// Count every slot's clock packet, which rides on `pid`, against that PID's transport
	/// buffer. Unpadded admission retains at least one media packet per slot.
	pub fn set_clock(&mut self, pid: u16) {
		self.clock = Some(pid);
	}

	/// Forget the buffers of `pid`, which carries no stream any more, so one that takes it
	/// over goes out under its own.
	pub fn forget(&mut self, pid: u16) {
		if self.buffers.remove(&pid).is_some() {
			self.remap();
		}
	}

	/// Whether a unit on `pid` is still to go out.
	pub fn holds(&self, pid: u16) -> bool {
		self.units.iter().any(|unit| unit.pid == pid && unit.tables.is_none())
	}

	/// Set the program tables as they stand. Every unit of them still to begin lays them, and
	/// takes over their clock PID, so a change reaches each copy not yet on its way.
	pub fn set_psi(&mut self, psi: Psi) -> Result<()> {
		aligned(&psi.packets)?;
		if let Some(flagged) = &psi.flagged {
			aligned(flagged)?;
		}
		if self.psi.as_ref() == Some(&psi) {
			return Ok(());
		}
		// Dropping the break flag once its copy is on its way revises nothing on the wire.
		let revised = self
			.psi
			.as_ref()
			.is_none_or(|old| old.packets != psi.packets || old.clock != psi.clock);
		self.psi = Some(psi);
		if revised {
			self.stated = self.stated.wrapping_add(1);
			self.revising = true;
			// A repeat not yet begun would follow the new tables out with the old.
			self.units.retain(|unit| unit.repeat.is_none() || unit.sent > 0);
		}
		self.retable();
		Ok(())
	}

	/// Repeat the SI table `key` (its PID and table ID) as `si` states it on the grid, as
	/// it repeats the program tables. Until the copy of a changed version the media
	/// lead goes out, the grid repeats the version in force.
	pub fn set_si(&mut self, key: SiKey, si: Si) -> Result<()> {
		aligned(&si.packets)?;
		let Si { packets, period } = si;
		match self.si.get_mut(&key) {
			Some(entry) => {
				entry.period = period;
				entry.set(packets);
			}
			None => {
				let state = SiState::pending(SiVersion::new(packets), None);
				self.si.insert(key, SiRepeat { period, state });
			}
		}
		Ok(())
	}

	/// Change how often the SI table `key` repeats, if the grid repeats it. A zero period leaves
	/// it to the media, which carry it with every frame.
	pub fn retime_si(&mut self, key: SiKey, period: Duration) {
		if period.is_zero() {
			self.forget_si(key);
		} else if let Some(entry) = self.si.get_mut(&key) {
			entry.period = period;
		}
	}

	/// Stop repeating the SI table `key`.
	pub fn forget_si(&mut self, key: SiKey) {
		self.si.remove(&key);
		self.units.retain(|unit| unit.si != Some(key) || unit.sent > 0);
	}

	/// Lay the tables as they stand in each unit of them still to begin, the first flagging
	/// the break when they do ([`Psi::flagged`]).
	fn retable(&mut self) {
		let Some(psi) = &self.psi else {
			return;
		};
		let mut flagged = psi.flagged.as_ref();
		let mut units = std::mem::take(&mut self.units);
		for unit in units.iter_mut().filter(|unit| unit.sent == 0) {
			let Some(program) = &mut unit.tables else {
				continue;
			};
			program.clock = psi.clock;
			program.laid = self.stated;
			program.flags = flagged.is_some();
			let packets = flagged.take().unwrap_or(&psi.packets);
			if unit.packets != *packets {
				unit.packets.clone_from(packets);
				unit.runs = self.runs(&unit.packets);
			}
		}
		self.units = units;
	}

	/// Attach caller data to the next unit. [`Slot::layout`] returns all attached items
	/// at its last wire packet, in insertion order. Clearing or dropping the unit drops its data.
	pub fn complete(&mut self, item: T) {
		self.completions.push(item);
	}

	/// Send the program tables ahead of the next unit pushed, under its deadline. Program
	/// tables ride one lane, so each version goes out after the one before it, and a revision
	/// is one boundary: no unit of a stream they add goes out before them, and their clock PID
	/// and multiplex rate take over only once they have gone out.
	pub fn lead(&mut self, tables: Tables) {
		self.lead = Some(tables);
	}

	/// Queue an access unit of one frame.
	pub fn push(&mut self, pid: u16, timing: Timing, packets: Vec<u8>, keyframe: bool) -> Result<()> {
		self.push_frames(pid, timing, packets, keyframe, Vec::new())
	}

	/// Queue an access unit on `pid` (whole TS packets, the tables muxed ahead of it first)
	/// with its exact transport deadline and decoder removal time. A PES that packs several
	/// frames lists each one's decode time and elementary bytes, in decode order, which leave
	/// the decoder buffer one by one; `timing` is then the first frame's.
	pub fn push_frames(
		&mut self,
		pid: u16,
		timing: Timing,
		packets: Vec<u8>,
		keyframe: bool,
		frames: Vec<(u128, usize)>,
	) -> Result<()> {
		self.queue(pid, timing, None, packets, keyframe, frames)
	}

	/// Queue a PES or section placed at `place` nanoseconds on the media timeline:
	/// its first byte goes out then, never earlier, with its TS header and `prefix` payload
	/// bytes (the section pointer field) just before it. It
	/// decodes at `decode`, or each of `frames` at its own time, as [`Self::push_frames`]
	/// lists them, which only the PID's decoder buffer reads: the unit misses no deadline.
	/// It yields to units due before it decodes, so a large one, such as a whole picture,
	/// shares the multiplex rather than holding it from placement until its last byte.
	pub fn push_placed(
		&mut self,
		pid: u16,
		(place, decode): (u128, u128),
		prefix: usize,
		packets: Vec<u8>,
		keyframe: bool,
		frames: Vec<(u128, usize)>,
	) -> Result<()> {
		let timing = Timing {
			by: decode.max(place),
			decode,
		};
		self.queue(pid, timing, Some((place, prefix)), packets, keyframe, frames)
	}

	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "queued frames and times are bounded at entry and headers are a subset of the total payload"
	)]
	fn queue(
		&mut self,
		pid: u16,
		timing: Timing,
		place: Option<(u128, usize)>,
		packets: Vec<u8>,
		keyframe: bool,
		mut frames: Vec<(u128, usize)>,
	) -> Result<()> {
		aligned(&packets)?;
		if let Some(tables) = &self.lead {
			check_rate(tables.rate)?;
		}
		if timing.by > Duration::MAX.as_nanos()
			|| timing.decode > Duration::MAX.as_nanos()
			|| frames
				.iter()
				.any(|&(decode, len)| decode > Duration::MAX.as_nanos() || len > packets.len())
			|| frames.first().is_some_and(|&(decode, _)| decode != timing.decode)
			|| !frames.is_sorted_by_key(|&(decode, _)| decode)
			|| place.is_some_and(|(_, prefix)| prefix > PAYLOAD)
		{
			return Err(Error::FrameRange(pid));
		}
		if frames.len() < 2 {
			frames.clear();
		}
		// An ended source relaxes deadlines, never buffer sizes: such a unit never fits.
		if let Some(size) = self.buffers.get(&pid).and_then(|buffer| buffer.size) {
			let on_pid = || {
				packets
					.as_chunks::<{ crate::PACKET_SIZE }>()
					.0
					.iter()
					.filter(|packet| self::pid(*packet) == pid)
			};
			let bytes: usize = on_pid().map(|packet| payload(packet).len()).sum();
			// The PES header leaves the decoder buffer with the first frame after it.
			if let Some(first) = frames.first_mut() {
				first.1 += bytes - on_pid().map(|packet| elementary(packet).len()).sum::<usize>();
			}
			// A placed PES's frames leave the buffer one by one as it streams in, so only each
			// has to fit; any other unit arrives whole by its first frame's decode time.
			if let Some(largest) = frames.iter().map(|&(_, bytes)| bytes).max().filter(|_| place.is_some()) {
				if largest > size {
					return Err(Error::Frame { pid, largest, size });
				}
			} else if bytes > size {
				// Only the error names the elementary size, so the PES headers are parsed here.
				let headers: usize = on_pid()
					.filter(|packet| packet[1] & 0x40 != 0)
					.map(|packet| payload(packet))
					.filter(|body| body.starts_with(&[0, 0, 1]) && body.len() >= 9)
					.map(|body| 9 + usize::from(body[8]))
					.sum();
				let elementary = bytes.saturating_sub(headers);
				return Err(Error::Unit {
					pid,
					elementary,
					bytes,
					size,
				});
			}
		}
		// Validate the entire unit before committing the leading tables or delivery data.
		if let Some(tables) = &mut self.lead {
			let pmt = self.pmt.ok_or(Error::Unset)?;
			let clock = self.psi.as_ref().ok_or(Error::Unset)?.clock;
			// Later tables wait too, so each version follows the one before it.
			let mut holds = std::mem::take(&mut tables.added);
			holds.extend([pid, pmt]);
			let program = Program {
				clock,
				rate: tables.rate,
				holds,
				leads: pid,
				laid: self.stated,
				flags: false,
			};
			self.lead = None;
			// They go out ahead of the first byte of a placed unit, which a decode time well past
			// its placement would otherwise let them hold the lane until, past later tables' due.
			let lead = Timing {
				by: place.map_or(timing.by, |(place, _)| place.min(timing.by)),
				..timing
			};
			// The unit they lead keeps its own start.
			let last = self.last;
			self.enqueue(pmt, lead, Vec::new(), Some(program));
			self.last = last;
			self.retable();
		}
		let completions = std::mem::take(&mut self.completions);
		if packets.is_empty() {
			return Ok(());
		}
		// Continue the grid until the last decoder removal, even when transport
		// has to finish earlier to allow the receiver to drain its buffer.
		let last = timing
			.by
			.max(frames.last().map_or(timing.decode, |&(decode, _)| decode));
		self.horizon = self.horizon.max(Some(last.div_ceil(PCR_INTERVAL.as_nanos())));
		let unit = self.enqueue(pid, timing, packets, None);
		unit.keyframe = keyframe;
		unit.place = place;
		unit.frames = frames;
		unit.completions = completions;
		Ok(())
	}

	/// Push a unit of `packets` on `pid` due by `timing`, after every unit pushed before it.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::expect_used,
		reason = "the new unit is the back element immediately after push_back and deadlines are bounded by Duration"
	)]
	fn enqueue(&mut self, pid: u16, timing: Timing, packets: Vec<u8>, tables: Option<Program>) -> &mut Unit<T> {
		let due = slot(timing.by);
		// A long silence cannot let resumed media precede its own send-ahead.
		let start = self
			.last
			.filter(|last| due.saturating_sub(*last) <= BACKFILL)
			.map_or(due, |last| (last + 1).min(due));
		self.last = Some(due);
		let runs = self.runs(&packets);
		let seq = self.seq;
		self.seq += 1;
		self.units.push_back(Unit {
			seq,
			pid,
			due,
			timing,
			start,
			packets,
			sent: 0,
			keyframe: false,
			late: self.next.is_some_and(|next| due < next),
			place: None,
			held: 0,
			frames: Vec::new(),
			runs,
			tables,
			repeat: None,
			si: None,
			completions: Vec::new(),
		});
		self.units.back_mut().expect("the unit just pushed")
	}

	/// The PIDs the program tables still to go out hold back, each with the first of them that
	/// does: a unit on one, pushed after those tables, waits for them. `left` is how many
	/// packets each unit has still to send.
	fn holding(&self, left: impl Fn(usize) -> usize) -> FxHashMap<u16, u64> {
		let mut held = FxHashMap::default();
		for (i, unit) in self.units.iter().enumerate() {
			let Some(program) = unit.tables.as_ref().filter(|_| left(i) > 0) else {
				continue;
			};
			for &pid in &program.holds {
				held.entry(pid).or_insert(unit.seq);
			}
		}
		held
	}

	/// Put in force what the tables of unit `i` carry, as their last packet goes out in slot
	/// `index`, if it is one.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "the finishing unit remains queued through enforcement and slot indices fit the timeline"
	)]
	fn enforce(&mut self, i: usize, index: u128) -> bool {
		let Some(program) = &self.units[i].tables else {
			return false;
		};
		let (clock, rate, laid) = (program.clock, program.rate, program.laid);
		self.revising &= laid != self.stated;
		// A copy the media leads is the grid's for its period too.
		if laid == self.stated {
			self.repeated = self.repeated.max(Some(index / REPEAT_SLOTS));
		}
		self.clock = Some(clock);
		self.apply_rate(rate);
		if std::mem::take(&mut self.opening) {
			self.clocked = self.clocked.max(index + OPENING);
		}
		true
	}

	/// Whether a unit, or packets held for the opening's clock, are still to go out.
	pub fn queued(&self) -> bool {
		!self.units.iter().all(Unit::idle) || !self.unclocked.is_empty()
	}

	/// Whether nothing is left to lay out: every unit sent, and the clock past its decode time.
	pub fn is_empty(&self) -> bool {
		// Packets held for the clock count once a slot has gone out, so slots run on to it.
		self.units.iter().all(Unit::idle)
			&& (self.unclocked.is_empty() || self.next.is_none())
			&& self
				.horizon
				.is_none_or(|horizon| self.next.is_some_and(|next| next > horizon))
	}

	/// Move each unit that has gone out whole into its decoder buffer.
	fn retire(&mut self) {
		for unit in self.units.iter().filter(|unit| unit.remaining() == 0) {
			self.decoding.extend(unit.leaving());
		}
		self.units.retain(|unit| unit.remaining() > 0);
	}

	/// PIDs whose next packet continues a PES or section already on the wire.
	pub fn interrupted(&self) -> impl Iterator<Item = u16> {
		self.units.iter().filter(|unit| unit.sent > 0).filter_map(|unit| {
			let packet = unit.packets.as_chunks::<{ crate::PACKET_SIZE }>().0.get(unit.sent)?;
			(packet[1] & 0x40 == 0).then(|| pid(packet))
		})
	}

	/// Drop everything queued and start the grid afresh.
	pub fn clear(&mut self) {
		self.units.clear();
		self.completions.clear();
		self.decoding.clear();
		self.transport.clear();
		self.system = None;
		self.mb.clear();
		self.next = None;
		self.skipped = false;
		// A new timeline counts its rate from slot zero, as one set before any slot went out.
		self.pace = self.pace.map(|pace| Pace::new(pace.rate));
		self.busy_slots = 0;
		self.horizon = None;
		self.last = None;
		self.ended = false;
		self.lead = None;
		// The tables go out again before the grid repeats them.
		self.repeated = None;
		for entry in self.si.values_mut() {
			// Nothing queued is left to go out, so no copy of an earlier version is on its way.
			let next = match std::mem::take(&mut entry.state) {
				SiState::Heard { wire: next, .. } | SiState::Pending { next, .. } | SiState::Revising { next, .. } => {
					next
				}
			};
			entry.state = SiState::pending(next, None);
		}
		self.held = None;
		self.revising = true;
		// An opening still pending stays: its tables never went out, so the reader has no clock
		// for the next timeline to continue.
		self.clocked = 0;
		self.unclocked.clear();
		self.deferred = None;
	}

	/// The first slot `unit` may go out in: [`ahead`] of its due slot, and never before the
	/// slot after the unit pushed ahead of it needs. A packed PES is due by its first frame.
	///
	/// A placed PES goes no earlier than the slot whose bytes reach its placement: at a
	/// multiplex rate the one whose span holds it, where [`Self::padded`] times each packet,
	/// and otherwise the first that opens at or after it, as nothing times the packets
	/// within an unpadded slot. Slot `index` opens one slot behind its boundary ([`grid_pcr`]).
	/// On a timeline that [opens](Self::open), it waits for the opening's PCR interval too.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "media times are bounded by Duration and computed in u128 nanoseconds"
	)]
	fn release(&self, unit: &Unit<T>) -> u128 {
		if let Some((place, _)) = unit.place {
			let slot = PCR_INTERVAL.as_nanos();
			let release = match self.pace {
				Some(_) => place / slot + 1,
				None => place.div_ceil(slot) + 1,
			};
			return release.max(self.clocked);
		}
		if unit.late {
			return 0;
		}
		let pid = unit.tables.as_ref().map_or(unit.pid, |program| program.leads);
		let ahead = ahead(self.buffers.get(&pid), self.window);
		unit.due.saturating_sub(ahead).min(unit.start)
	}

	/// The slot [`Self::next`] lays out next, with `known` as it would be given.
	fn index(&self, known: Option<u128>) -> Option<u128> {
		let first = self
			.units
			.iter()
			.filter(|unit| !unit.idle())
			.map(|unit| self.release(unit))
			.min();
		match (self.next, first) {
			(None, None) => None,
			(None, Some(first)) => Some(first),
			// Skip the empty slots of a long gap, keeping the second before what comes next.
			(Some(next), first) => {
				let mut target = first.or(known);
				// The opening's PCR interval runs slot by slot to its gate, so what it holds goes
				// out on a clock the reader has measured.
				if self.opening || !self.unclocked.is_empty() {
					target = target.map(|target| target.min(self.clocked));
				}
				Some(next.max(target.map_or(0, |target| target.saturating_sub(BACKFILL))))
			}
		}
	}

	/// The next slot to lay out, and the first slot a unit still to be pushed could go out in
	/// once every unit that may ride it is known: the `known` that settles it. A running
	/// clock can settle the very next slot before one with queued media comes due.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the next boundary is one interval past a slot in the Duration timeline"
	)]
	pub fn upcoming(&self, continuous: bool) -> Option<(u128, u128)> {
		let index = self.next.filter(|_| continuous).or_else(|| self.index(None))?;
		Some((index, index + 1))
	}

	/// Current padding bitrate in bits per second, absent for variable-rate output.
	pub fn rate(&self) -> Option<u64> {
		self.pace.map(|pace| pace.rate)
	}

	/// The rate the next slot is laid at, and where its packets count from.
	pub fn pace(&self) -> Option<Pace> {
		self.pace
	}

	/// Skip slots in an empty grid after its sink fell behind.
	pub fn skip_empty(&mut self, index: u128) -> Result<()> {
		if !self.is_empty() || index > slot(Duration::MAX.as_nanos()) || self.next.is_some_and(|next| index < next) {
			return Err(Error::Skip);
		}
		self.skipped |= self.next.is_some_and(|next| next < index);
		self.next = Some(index);
		Ok(())
	}

	#[cfg(test)]
	pub fn next(&mut self, known: Option<u128>) -> Result<Option<Slot<T>>> {
		self.advance(known, false)
	}

	/// Lay out the next slot, if it is settled.
	///
	/// `known` is the first slot a unit still to be pushed could go out in,
	/// which settles every slot before it; `None` means nothing more is coming, so every
	/// queued unit goes out and the clock runs on to the last decode time.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "lanes index the same queue until the end of the slot and each admission consumes at most the remaining packets"
	)]
	pub fn advance(&mut self, known: Option<u128>, continuous: bool) -> Result<Option<Slot<T>>> {
		if known.is_none() && self.is_empty() {
			return Ok(None);
		}
		let Some(index) = self.next.filter(|_| continuous).or_else(|| self.index(known)) else {
			return Ok(None);
		};
		if index > slot(Duration::MAX.as_nanos()) {
			return Err(Error::Skip);
		}
		if known.is_some_and(|known| index >= known) {
			return Ok(None);
		}
		// The first tables finish in the first slot unless their buffers hold them back, and a
		// placed unit beside them there would go out ahead of its clock.
		if self.opening && self.next.is_none() {
			self.clocked = index + OPENING;
		}
		// Those held behind earlier ones wait for them to finish.
		if !self.opening && index >= self.clocked && !self.unclocked.is_empty() && !self.deferring() {
			let packets = std::mem::take(&mut self.unclocked);
			let by = (index + 1) * PCR_INTERVAL.as_nanos();
			// They follow no unit, so the next one pushed keeps its own start.
			let last = self.last;
			let unit = self.enqueue(pid(&packets), Timing { by, decode: by }, packets, None);
			unit.late = true;
			self.deferred = Some(unit.seq);
			self.last = last;
		}
		self.repeat(index);
		self.repeat_si(index);
		// A long outage jumps to the start of its backfill. Flag that first PCR, not a
		// still-queued slot on the old clock, nor the media slot after the backfill.
		let discontinuity = std::mem::take(&mut self.skipped) || self.next.is_some_and(|next| index > next);
		self.next = Some(index + 1);
		if let Some(pace) = self.pace {
			let mut out = self.padded(index, pace)?;
			out.discontinuity = discontinuity;
			self.heard(index, &out.packets);
			return Ok(Some(out));
		}

		let clock = self.clock;
		let (mut take, admitted) = self.admit(index, usize::MAX);
		// A placed PES is due only once released, which may come after its due slot. A unit
		// forced out takes the tables ahead of it that hold it back along.
		let mut forced: Vec<bool> = self
			.units
			.iter()
			.map(|unit| unit.due <= index && self.release(unit) <= index)
			.collect();
		for j in (0..self.units.len()).rev() {
			if !forced[j] {
				continue;
			}
			let pid = self.units[j].pid;
			for (unit, forced) in self.units.iter().zip(forced.iter_mut()).take(j) {
				if unit.tables.as_ref().is_some_and(|program| program.holds.contains(&pid)) {
					*forced = true;
				}
			}
		}
		// A copy of the tables forced out goes whole, so every other copy on its way finishes
		// with it, leaving none part-way for it to interrupt.
		if (0..self.units.len()).any(|i| forced[i] && self.units[i].is_tables()) {
			for (i, unit) in self.units.iter().enumerate() {
				forced[i] |= unit.is_tables() && (unit.sent > 0 || take[i] > 0);
			}
		}
		// A unit forced out takes its sections whole, so a grid copy of SI on their PID that it
		// would interrupt goes whole first.
		for i in 0..self.units.len() {
			let unit = &self.units[i];
			if let Some((pid, _)) = unit.si
				&& !forced[i]
				&& (unit.sent > 0 || take[i] > 0)
				&& (0..self.units.len()).any(|j| {
					let other = &self.units[j];
					j != i && forced[j] && other.packets_on(other.sent..other.count(), pid) > 0
				}) {
				forced[i] = true;
			}
		}
		for ((unit, take), forced) in self.units.iter_mut().zip(take.iter_mut()).zip(forced) {
			if forced && *take < unit.remaining() {
				if self.buffers.get(&unit.pid).is_some_and(|buffer| buffer.size.is_some()) {
					unit.held += unit.packets_on(unit.sent + *take..unit.count(), unit.pid) * PAYLOAD;
				}
				*take = unit.remaining();
			}
		}

		let mut packets = Vec::new();
		let mut keyframe = false;
		let mut units = Vec::new();
		let mut begun = 0;
		let mut completions = Vec::new();
		// The copies of the tables go out together where the first stands in the queue: any on
		// its way first, then as admitted, then any forced out, so the one left part-way is last.
		let tables = |i: &usize| self.units[*i].is_tables() && take[*i] > 0;
		let mut copies: Vec<usize> = (0..self.units.len())
			.filter(|i| tables(i) && self.units[*i].sent > 0)
			.collect();
		copies.extend(admitted.iter().filter(|i| tables(i) && self.units[**i].sent == 0));
		copies.extend((0..self.units.len()).filter(|i| tables(i) && !admitted.contains(i) && self.units[*i].sent == 0));
		let mut order = Vec::new();
		for i in 0..self.units.len() {
			if !tables(&i) {
				order.push(i);
			} else if !copies.is_empty() {
				order.append(&mut copies);
			}
		}
		// The clock and rate the copies laid so far in the slot put in force, and the last one's
		// unflagged version.
		let (mut in_force, mut version) = ((self.clock, self.rate()), None);
		for i in order {
			let (unit, take) = (&mut self.units[i], take[i]);
			if take == 0 {
				continue;
			}
			if unit.is_tables() {
				let sets = unit.tables.as_ref().map(|program| (Some(program.clock), program.rate));
				// The slot lays its copies back to back, faster than TBsys passes them on: one of
				// the version laid just before it, putting nothing new in force, adds only a burst.
				// It is done where it stands, as padded once Bsys holds the copy.
				if unit.sent == 0
					&& version.is_some()
					&& unit.version() == version
					&& sets.is_none_or(|sets| sets == in_force)
				{
					unit.packets.clear();
					unit.runs.clear();
					begun += usize::from(unit.tables.is_some());
					continue;
				}
				in_force = sets.unwrap_or(in_force);
				version = unit.version();
			}
			if unit.sent == 0 {
				keyframe |= unit.keyframe;
				begun += usize::from(unit.tables.is_some());
				// Only the tables muxed ahead of a frame that wrote nothing, or repeated, are no
				// access unit.
				if unit.is_media() && unit.packets_on(0..unit.count(), unit.pid) > 0 {
					units.extend(std::iter::repeat_n(unit.pid, unit.frames.len().max(1)));
				}
			}
			let from = unit.sent * crate::PACKET_SIZE;
			packets.extend_from_slice(&unit.packets[from..from + take * crate::PACKET_SIZE]);
			unit.sent += take;
			if unit.remaining() == 0 && !unit.completions.is_empty() {
				completions.push((
					packets.len() / crate::PACKET_SIZE - 1,
					std::mem::take(&mut unit.completions),
				));
			}
		}
		let tables = (0..self.units.len())
			.filter(|&i| self.units[i].remaining() == 0 && self.enforce(i, index))
			.count();
		self.retire();
		self.heard(index, &packets);
		Ok(Some(Slot {
			index,
			pace: None,
			discontinuity,
			pcr: grid_pcr(index) as u64,
			packets,
			nulls: 0,
			keyframe,
			units,
			positions: None,
			clocked: false,
			clock,
			tables,
			begun,
			completions,
		}))
	}

	/// Queue a copy of the tables in force as slot `index` opens a [`TABLE_REPEAT`] period.
	///
	/// The tables otherwise go out only ahead of the media they were muxed with, as far ahead
	/// of its deadline as its buffers let it go, so their spacing on the wire follows that
	/// media's send-ahead rather than any clock. A copy the media leads covers its own period,
	/// so the grid adds one only to a period without. The copy is due in its slot and goes out
	/// as soon as TBsys and Bsys take it, past the copies the media leads when it matches them,
	/// never past a different version; padded, a copy of the same tables still in Bsys covers
	/// it ([`Self::covered`]), and unpadded, one laid before it in the same slot. Periods are
	/// absolute on the grid, so two exporters of a broadcast that saw the same rate history
	/// repeat in the same slots.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "table repetition uses nonzero fixed slot periods on the Duration timeline"
	)]
	fn repeat(&mut self, index: u128) {
		let period = index / REPEAT_SLOTS;
		// Tables too large for Bsys to take each period repeat as fast as it takes them.
		let pending = self.units.iter().any(|unit| unit.repeat.is_some());
		// A copy that changes the rate goes out whatever Bsys holds, so none waits on a repeat.
		let rerating = self
			.units
			.iter()
			.any(|unit| unit.tables.as_ref().is_some_and(|program| program.rate != self.rate()));
		// Only media still to go out is repeated around: a clock running on without it, through
		// a stall or as a tail ahead of a switch, carries only the clock.
		let flowing = self.units.iter().any(Unit::is_media);
		if self.opening
			|| self.revising
			|| pending
			|| rerating
			|| !flowing
			|| self.repeated.is_some_and(|last| period <= last)
		{
			return;
		}
		let Some(psi) = &self.psi else {
			return;
		};
		#[cfg(test)]
		if !self.grid {
			return;
		}
		self.repeated = Some(period);
		let packets = psi.packets.clone();
		let by = (index + 1) * PCR_INTERVAL.as_nanos();
		// On the PAT's lane of its own, so it waits on no copy the media leads; it follows no
		// unit, so the next one pushed keeps its own start.
		let last = self.last;
		let stated = self.stated;
		let unit = self.enqueue(0, Timing { by, decode: by }, packets, None);
		unit.late = true;
		unit.repeat = Some(stated);
		self.last = last;
	}

	/// Queue a copy of each SI table the wire has gone without for [`SiRepeat::after`] slots by
	/// slot `index`. The media lead copies on their own timeline, which a frame's send-ahead
	/// moves on the wire, so the grid fills the gaps a change in it leaves, such as video far
	/// ahead followed by audio alone. A copy ahead of a unit released to go out now covers it, and
	/// like [`Self::repeat`] it adds none while no media is still to go out. The copy goes first
	/// in the slot and is due in it, and none goes while a copy of a section on its PID is
	/// part-way, so the sections on a PID never interleave. Once the copy of a revision the media
	/// lead is released, no copy of the version it replaces is still to begin, so none follows it.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the SI period is checked before division and due times use u128 nanoseconds"
	)]
	fn repeat_si(&mut self, index: u128) {
		let revised: Vec<SiKey> = self
			.si
			.iter()
			.filter(|(key, entry)| {
				matches!(entry.state, SiState::Revising { .. })
					&& self.units.iter().any(|unit| {
						self.release(unit) <= index && unit.leads(key.0, |section| entry.state.revises(section))
					})
			})
			.map(|(key, _)| *key)
			.collect();
		self.supersede(&revised);
		if self.opening || !self.units.iter().any(Unit::is_media) {
			return;
		}
		let due: Vec<(SiKey, Vec<u8>)> = self
			.si
			.iter()
			.filter(|(key, _)| !revised.contains(key))
			.filter_map(|(key, entry)| {
				let (wire, heard) = entry.wire()?;
				let covered = index < heard + entry.after()
					|| self.units.iter().any(|unit| {
						unit.si == Some(*key)
							|| unit.open_on(key.0)
							|| (self.release(unit) <= index && unit.leads(key.0, |section| entry.begins(section)))
					});
				(!covered).then(|| (*key, wire.packets.clone()))
			})
			.collect();
		for (key, packets) in due {
			let by = (index + 1) * PCR_INTERVAL.as_nanos();
			// It follows no unit, so the next one pushed keeps its own start.
			let last = self.last;
			let unit = self.enqueue(key.0, Timing { by, decode: by }, packets, None);
			unit.late = true;
			unit.si = Some(key);
			self.last = last;
			self.units.rotate_right(1);
		}
	}

	/// Cut the grid's copies of the SI tables `revised` short at the end of any section part-way
	/// on the wire, dropping those with none, so the version a revision replaces never follows it.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "the unsent suffix starts at a whole packet and truncation stops at the next section boundary"
	)]
	fn supersede(&mut self, revised: &[SiKey]) {
		if revised.is_empty() {
			return;
		}
		for i in 0..self.units.len() {
			let unit = &self.units[i];
			if unit.si.is_none_or(|key| !revised.contains(&key)) {
				continue;
			}
			let rest = &unit.packets.as_chunks::<{ crate::PACKET_SIZE }>().0[unit.sent..];
			let end = unit.sent
				+ rest
					.iter()
					.position(|packet| packet[1] & 0x40 != 0)
					.unwrap_or(rest.len());
			if end < unit.count() {
				let mut packets = std::mem::take(&mut self.units[i].packets);
				packets.truncate(end * crate::PACKET_SIZE);
				self.units[i].runs = self.runs(&packets);
				self.units[i].packets = packets;
			}
		}
		self.units
			.retain(|unit| unit.remaining() > 0 || unit.si.is_none_or(|key| !revised.contains(&key)));
	}

	/// Note each SI table a copy of which begins in `packets`, laid in slot `index`: it covers
	/// its period, and a revision's copy puts it in force for the grid to repeat, dropping any
	/// copy of the version it replaces still to begin.
	fn heard(&mut self, index: u128, packets: &[u8]) {
		if self.si.is_empty() {
			return;
		}
		let mut revised = Vec::new();
		for packet in packets.as_chunks::<{ crate::PACKET_SIZE }>().0 {
			if packet[1] & 0x40 == 0 {
				continue;
			}
			let (pid, section) = (pid(packet), section(packet));
			for (key, entry) in self.si.range_mut((pid, 0)..=(pid, u8::MAX)) {
				if entry.hear(index, section) {
					revised.push(*key);
				}
			}
		}
		self.supersede(&revised);
	}

	/// Whether unit `i`'s next packet, on SI `pid`, must wait for a section another unit has
	/// part-way on it, so the two never interleave.
	#[expect(
		clippy::indexing_slicing,
		reason = "the PID was selected from the active SI table map"
	)]
	fn si_held(&self, i: usize, pid: u16) -> bool {
		self.si.range((pid, 0)..=(pid, u8::MAX)).next().is_some()
			&& !self.units[i].open_on(pid)
			&& self
				.units
				.iter()
				.enumerate()
				.any(|(j, unit)| j != i && unit.open_on(pid))
	}

	/// Plan the packets and null positions together, against the actual transport clock.
	/// Decoder removal and the delivery deadline stay exact even between PCR grid points.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "the checked rate bounds slot size, lanes index a fixed unit queue and removals debit only previously admitted bytes"
	)]
	fn padded(&mut self, index: u128, pace: Pace) -> Result<Slot<T>> {
		let rate = pace.rate;
		let first = pace.before(index);
		let count = (pace.before(index + 1) - first).max(1) as usize;
		let time = |position: usize| pace.time(first + position as u128) as i128 - PCR_INTERVAL.as_nanos() as i128;
		let mut out = Slot {
			index,
			pace: Some(pace),
			discontinuity: false,
			pcr: pace.pcr(index) as u64,
			packets: Vec::new(),
			nulls: count - 1,
			keyframe: false,
			units: Vec::new(),
			positions: Some(Vec::new()),
			clocked: false,
			clock: self.clock,
			tables: 0,
			begun: 0,
			completions: Vec::new(),
		};
		let clock = self.clock.filter(|pid| self.buffers.contains_key(pid));
		let mut holding = self.holding(|i| self.units[i].remaining());
		// A new multiplex rate changes Rsys from this slot on, and Bsys keeps the bytes it holds.
		let rsys = system_rate(rate);
		if let Some((empty, before)) = self.system
			&& before != rsys
		{
			let left = (empty - time(0)).max(0) as u128;
			self.system = Some((time(0) + (left * before).div_ceil(rsys) as i128, rsys));
		}
		// How long Bsys takes at Rsys to remove a packet.
		let hold = (crate::PACKET_SIZE as u128 * 8 * 1_000_000_000).div_ceil(rsys) as i128;
		// A lower rate's first slot may begin up to a packet of its own before this one ends,
		// so Rsys may fall as far as its floor anywhere in this slot. Every system packet must
		// fit Bsys as it would be had Rsys fallen at the slot's start, which at or below 40
		// Mb/s, where Rsys is its floor, is Bsys itself.
		let floor = system_rate(0);
		let mut floored = self
			.system
			.map(|(empty, rsys)| time(0) + ((empty - time(0)).max(0) as u128 * rsys).div_ceil(floor) as i128);
		let floor_hold = (crate::PACKET_SIZE as u128 * 8 * 1_000_000_000).div_ceil(floor) as i128;
		let floor_room = (BSYS * 8 * 1_000_000_000 / floor) as i128;
		// The transport buffer every slot's PCR rides and how long it holds the packet carrying
		// it, which each later slot's PCR may add to a busy stretch without the chance to wait.
		let clock_buffer = clock.map(|pid| {
			let rate = u128::from(self.buffers[&pid].rate);
			let duration = (crate::PACKET_SIZE as u128 * 8 * 1_000_000_000).div_ceil(rate) as i128;
			(self.transport_buffer(pid), duration)
		});
		// One head per PID preserves decode order without walking all future units at every
		// transport position. Removal events keep occupancy work proportional to units.
		let mut lanes: Vec<VecDeque<usize>> = Vec::new();
		let mut lane_by_pid = FxHashMap::default();
		let mut occupancy: FxHashMap<u16, usize> = FxHashMap::default();
		let mut removals = Vec::new();
		self.decoding.retain(|&(_, decode, _)| decode as i128 > time(0));
		for &(pid, decode, held) in &self.decoding {
			*occupancy.entry(pid).or_default() += held;
			removals.push((decode, pid, None, held));
		}
		for (i, unit) in self.units.iter().enumerate() {
			let lane = *lane_by_pid.entry(unit.pid).or_insert_with(|| {
				lanes.push(VecDeque::new());
				lanes.len() - 1
			});
			lanes[lane].push_back(i);
			if unit.last_decode() as i128 > time(0) {
				*occupancy.entry(unit.pid).or_default() += unit.held;
				for (decode, bytes) in unit.frames().filter(|&(decode, _)| decode as i128 > time(0)) {
					removals.push((decode, unit.pid, Some(i), bytes));
				}
			}
		}
		removals.sort_by_key(|event| event.0);
		let mut removals = removals.into_iter().peekable();
		let mut ready: BinaryHeap<Reverse<(u128, usize)>> = lanes
			.iter()
			.enumerate()
			.filter_map(|(lane, units)| {
				let unit = &self.units[*units.front()?];
				(self.release(unit) <= index).then_some(Reverse((unit.by_at(unit.sent), lane)))
			})
			.collect();
		let mut waiting: BinaryHeap<Reverse<(i128, usize)>> = BinaryHeap::new();
		let mut position = 0;
		loop {
			// The next slot starts at time(count). Settle through that boundary
			// even when padding jumps straight past the remaining positions.
			let now = time(position.min(count));
			while let Some((_, pid, unit, held)) = removals.next_if(|event| event.0 as i128 <= now) {
				let held = unit.map_or(held, |i| {
					let unit = &mut self.units[i];
					let take = held.min(unit.held);
					unit.held -= take;
					take
				});
				*occupancy.entry(pid).or_default() -= held;
			}
			if position >= count {
				break;
			}
			while waiting.peek().is_some_and(|Reverse((at, _))| *at <= now) {
				let Reverse((_, lane)) = waiting.pop().ok_or(Error::Packets)?;
				let unit = &self.units[*lanes[lane].front().ok_or(Error::Packets)?];
				ready.push(Reverse((unit.by_at(unit.sent), lane)));
			}
			let mut emitted = false;
			// The slot's PCR opens it. Its PID's next packet carries it there when it can go
			// out at once, which spares the slot a clock packet; the other PIDs wait a position.
			let mut passed = Vec::new();
			while let Some(Reverse((by, lane))) = ready.pop() {
				let i = *lanes[lane].front().ok_or(Error::Packets)?;
				let unit = &self.units[i];
				// First tables that finish past the first slot hold back what was released beside
				// them.
				if holding.get(&unit.pid).is_some_and(|&seq| seq < unit.seq) || self.release(unit) > index {
					passed.push(Reverse((by, lane)));
					continue;
				}
				// A copy of tables the receiver still holds in Bsys adds nothing: it is done where
				// it stands, so copies of one version go out at least a Bsys drain apart.
				if unit.sent == 0 && self.covered(i, now) && !held_back(&self.units, i) {
					let unit = &mut self.units[i];
					unit.packets.clear();
					unit.runs.clear();
					out.begun += usize::from(unit.tables.is_some());
					lanes[lane].pop_front();
					if self.enforce(i, index) {
						out.tables += 1;
						holding = self.holding(|i| self.units[i].remaining());
					}
					if let Some(&i) = lanes[lane].front()
						&& self.release(&self.units[i]) <= index
					{
						ready.push(Reverse((self.units[i].by_at(self.units[i].sent), lane)));
					}
					// What it held back may go at this position.
					ready.extend(passed.drain(..));
					continue;
				}
				let rest = &unit.packets[unit.sent * crate::PACKET_SIZE..];
				let opening = match position {
					0 => match clock.filter(|&clock| self::pid(rest) == clock) {
						Some(_) => with_pcr(rest, out.pcr),
						None => None,
					},
					_ => None,
				};
				if position == 0 && opening.is_none() {
					passed.push(Reverse((by, lane)));
					continue;
				}
				let packet = opening.as_deref().unwrap_or(rest);
				let packet = &packet[..crate::PACKET_SIZE];
				let pid = self::pid(packet);
				// The first PES or section byte waits, with its TS header and pointer just before it.
				if let Some((place, prefix)) = unit.place
					&& pid == unit.pid
					&& packet[1] & 0x40 != 0
				{
					let header = (crate::PACKET_SIZE - payload(packet).len() + prefix) as u128;
					let at = place as i128 - (header * 8 * 1_000_000_000 / u128::from(rate)) as i128;
					if now < at {
						waiting.push(Reverse((at, lane)));
						continue;
					}
				}
				let buffer = self.buffers.get(&pid);
				let duration = buffer.map_or(0, |buffer| {
					(crate::PACKET_SIZE as u128 * 8 * 1_000_000_000).div_ceil(u128::from(buffer.rate))
				});
				let tb = self.transport_buffer(pid);
				if (tb == 0 && held_back(&self.units, i)) || self.si_held(i, pid) {
					passed.push(Reverse((by, lane)));
					continue;
				}
				let (last, since) = self.transport.get(&tb).copied().unwrap_or((now, now));
				// A receiver reads time off the PCR, to a system clock tick, so the buffer counts as
				// empty only once its last packet has left a tick before this one arrives.
				let empty = last + TICK <= now;
				let since = if empty { now } else { since };
				let drained = last.max(now) + duration as i128;
				if let Some(buffer) = buffer {
					let capacity = buffer.transport as u128 * 8 * 1_000_000_000 / u128::from(buffer.rate);
					if drained - now > capacity as i128 {
						let ready = drained - capacity as i128;
						waiting.push(Reverse((ready, lane)));
						continue;
					}
					// The next slot's mandatory clock packet must fit even at a full buffer.
					if clock_buffer.is_some_and(|(clock, _)| clock == tb)
						&& drained > time(count) + capacity as i128 - duration as i128
					{
						continue;
					}
				}
				// Video's payload goes on from MB into EB at Rbx as it leaves the transport
				// buffer, its PES header discarded, so only payload counts against the leak. MB
				// runs up to BSmux ahead of the leak, 4 ms of the larger of Rbx and 2 Mb/s: the
				// room 2.14.3.1 gives it for the multiplex's other PIDs, so the leak never idles
				// while they take a few positions, and BSoh is left for the PES headers.
				let leak = buffer.and_then(|buffer| buffer.leak).map(|leak| {
					let free = last.max(now);
					let from = self.mb.get(&pid).copied().unwrap_or(free).max(free);
					let bits = elementary(packet).len() as u128 * 8 * 1_000_000_000;
					let leaked = from + bits.div_ceil(u128::from(leak)) as i128;
					let room = 4_000_000 * u128::from(leak.max(2_000_000)) / u128::from(leak);
					(leaked, room as i128)
				});
				if let Some((leaked, capacity)) = leak
					&& leaked - now > capacity
				{
					waiting.push(Reverse((leaked - capacity, lane)));
					continue;
				}
				// No byte leaves the transport buffer before it has arrived: below Rx, the
				// multiplex rate decides when the packet's last byte gets there.
				let arrived = drained.max(time(position + 1));
				let done = leak.map_or(arrived, |(leaked, _)| arrived.max(leaked));
				// TBsys passes a system packet whole into Bsys, each byte as it leaves (2.4.2.3),
				// and Bsys empties at Rsys whenever it holds one, so it holds the most as the
				// packet's last byte gets there. Past BSsys at the floor the packet waits for Bsys
				// to drain: from the time this gives, it fits whatever TBsys then holds. With the
				// clock on TBsys, the next slot's clock packet must fit after it, or it waits for
				// the next slot, as starting later in this one leaves more at its end.
				let bsys = (tb == 0).then(|| {
					let before = self.system.map_or(i128::MIN, |(empty, _)| empty);
					let empty = before.max(last.max(now)) + hold;
					let floor_before = floored.unwrap_or(i128::MIN);
					let floor_empty = floor_before.max(last.max(now)) + floor_hold;
					let clocked = clock_buffer.is_some_and(|(clock, _)| clock == 0)
						&& (floor_empty - time(count)).max(0) as u128 * floor
							> (BSYS - crate::PACKET_SIZE as u128) * 8 * 1_000_000_000;
					let ready = match floor_empty - arrived > floor_room {
						true => Some(floor_before + floor_hold - duration as i128 - floor_room),
						false => clocked.then_some(time(count)),
					};
					(empty, floor_empty, ready)
				});
				if let Some((_, _, Some(ready))) = bsys {
					waiting.push(Reverse((ready, lane)));
					continue;
				}
				// A transport buffer must empty at least once a second (2.4.2.3), so a PID kept
				// busy that long waits for it to. Every later slot's clock packet that arrives
				// before the buffer empties extends the stretch without the chance to wait.
				let mut busy = arrived;
				if let Some((_, duration)) = clock_buffer.filter(|&(clock, _)| clock == tb) {
					let mut next = index + 1;
					while busy - since <= TB_EMPTY.as_nanos() as i128 {
						let start = (pace.before(next) - first) as usize;
						if busy + TICK <= time(start) {
							break;
						}
						busy = (busy.max(time(start)) + duration).max(time(start + 1));
						next += 1;
					}
				}
				if busy - since > TB_EMPTY.as_nanos() as i128 {
					waiting.push(Reverse((last + TICK, lane)));
					continue;
				}
				let bytes = if pid == unit.pid && buffer.is_some_and(|buffer| buffer.size.is_some()) {
					payload(packet).len()
				} else {
					0
				};
				if let Some(size) = buffer.and_then(|buffer| buffer.size)
					&& occupancy.get(&pid).copied().unwrap_or(0) + bytes > size
				{
					if let Some(event) = removals.peek() {
						let ready = event.0 as i128;
						waiting.push(Reverse((ready, lane)));
					}
					continue;
				}
				if !self.ended
					&& !unit.late && unit.place.is_none()
					&& pid == unit.pid
					&& done > unit.decode_at(unit.sent) as i128
				{
					return Err(self.missed(pid, index, rate));
				}
				self.transport.insert(tb, (arrived, since));
				if let Some((empty, floor_empty, _)) = bsys {
					self.system = Some((empty, rsys));
					floored = Some(floor_empty);
				}
				if let Some((leaked, _)) = leak {
					self.mb.insert(pid, leaked);
				}
				out.positions.get_or_insert_default().push(position);
				out.packets.extend_from_slice(packet);
				// A packet carrying the PCR takes the clock packet's position, any other a null's.
				if let Some(rest) = opening {
					let unit = &mut self.units[i];
					unit.packets.truncate(unit.sent * crate::PACKET_SIZE);
					unit.packets.extend_from_slice(&rest);
					// The rest is all on this PID, so only a clock on a table PID rewrites a table.
					if tb == 0 {
						self.units[i].runs = self.runs(&self.units[i].packets);
					}
					out.clocked = true;
				} else {
					out.nulls -= 1;
				}
				let unit = &mut self.units[i];
				if unit.sent == 0 {
					out.keyframe |= unit.keyframe;
					out.begun += usize::from(unit.tables.is_some());
					if unit.is_media() && unit.packets_on(0..unit.count(), unit.pid) > 0 {
						out.units
							.extend(std::iter::repeat_n(unit.pid, unit.frames.len().max(1)));
					}
				}
				unit.sent += 1;
				if unit.last_decode() as i128 > now {
					unit.held += bytes;
					*occupancy.entry(unit.pid).or_default() += bytes;
				}
				if unit.remaining() == 0 {
					if !unit.completions.is_empty() {
						out.completions.push((
							out.packets.len() / crate::PACKET_SIZE - 1,
							std::mem::take(&mut unit.completions),
						));
					}
					if let Some(version) = unit.version().filter(|_| !unit.runs.is_empty())
						&& let Some((empty, _)) = self.system
					{
						self.held = Some((version, empty));
					}
					lanes[lane].pop_front();
					if self.enforce(i, index) {
						out.tables += 1;
						holding = self.holding(|i| self.units[i].remaining());
					}
				}
				if let Some(&i) = lanes[lane].front() {
					let unit = &self.units[i];
					if self.release(unit) <= index {
						ready.push(Reverse((unit.by_at(unit.sent), lane)));
					}
				}
				emitted = true;
				break;
			}
			ready.extend(passed);
			if position == 0 && !emitted {
				// A clock packet of its own opens the slot, and its PID's transport buffer
				// takes it first.
				if let Some((tb, duration)) = clock_buffer {
					let (free, since) = self.transport.entry(tb).or_insert((time(0), time(0)));
					if *free + TICK <= time(0) {
						*since = time(0);
					}
					let start = (*free).max(time(0));
					*free = (start + duration).max(time(1));
					// From TBsys it goes on into Bsys, as a table would.
					if tb == 0 {
						let before = self.system.map_or(i128::MIN, |(empty, _)| empty);
						self.system = Some((before.max(start) + hold, rsys));
						floored = Some(floored.unwrap_or(i128::MIN).max(start) + floor_hold);
					}
				}
				position = 1;
			} else if emitted {
				position += 1;
			} else if let Some(Reverse((next, _))) = waiting.peek() {
				// Nothing can use intervening null positions. Jump to the first packet at the
				// receiver event instead of scanning the multiplex rate's worth of padding.
				let packet = pace.packet_at((*next + PCR_INTERVAL.as_nanos() as i128).max(0) as u128);
				position = (packet.saturating_sub(first) as usize).max(position + 1);
			} else {
				position = count;
			}
		}
		let end = time(count);
		if !self.ended
			&& let Some(unit) = self.units.iter().find(|unit| {
				!unit.late && unit.place.is_none() && unit.by_at(unit.sent) as i128 <= end && unit.remaining() > 0
			}) {
			return Err(self.missed(unit.pid, index, rate));
		}
		self.retire();
		self.busy_slots = if out.nulls > 0 { 0 } else { self.busy_slots + 1 };
		Ok(out)
	}

	/// Whether unit `i` copies the tables a copy still in Bsys at `now` holds, changing no clock
	/// or rate, so it may add nothing.
	#[expect(
		clippy::indexing_slicing,
		reason = "the candidate indices come from the current unit queue"
	)]
	fn covered(&self, i: usize, now: i128) -> bool {
		let unit = &self.units[i];
		let changes = unit
			.tables
			.as_ref()
			.is_some_and(|program| Some(program.clock) != self.clock || program.rate != self.rate());
		#[cfg(test)]
		if !self.grid {
			return false;
		}
		!self.opening
			&& !changes
			&& unit
				.version()
				.is_some_and(|version| self.held.is_some_and(|(held, out)| held == version && now < out))
	}

	/// The error for a unit on `pid` that misses its decode deadline at `rate`, naming what
	/// would carry it: the delay at which it goes as far ahead as its decoder buffer holds,
	/// where the window cut it short, else a faster multiplex.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "deadline estimates widen the packet count and rate before scaling"
	)]
	fn missed(&self, pid: u16, index: u128, rate: u64) -> Error {
		// Every slot since the last with a spare null position went out full, so the packets
		// released by now and still unsent built up over that stretch alone. Units not yet
		// released are the delay's lookahead, not a deficit.
		let backlog: u128 = self
			.units
			.iter()
			.filter(|unit| self.release(unit) <= index)
			.map(|unit| unit.remaining() as u128)
			.sum();
		let elapsed = (self.busy_slots + 1) * PCR_INTERVAL.as_nanos();
		let needed = u128::from(rate) + (backlog * crate::PACKET_SIZE as u128 * 8 * 1_000_000_000).div_ceil(elapsed);
		let reach = self
			.buffers
			.get(&pid)
			.filter(|buffer| buffer.size.is_some())
			.map(|buffer| slot(buffer.reach.as_nanos()))
			.filter(|&reach| reach > self.window);
		match reach {
			Some(reach) => Error::Late {
				pid,
				rate,
				needed,
				delay: PCR_INTERVAL * u32::try_from(reach).unwrap_or(u32::MAX),
			},
			None => Error::Rate { pid, rate, needed },
		}
	}

	/// How many of each unit's packets slot `index` carries, at most `budget` in all.
	///
	/// Earliest deadline first across PIDs. A PID whose unit stops short (its buffers full,
	/// or not yet released) takes nothing more this slot, so each keeps its own order; a copy
	/// of the tables stopping part-way stops every other copy, whichever lane it rides. Also
	/// returns the units in the order they were admitted.
	#[expect(
		clippy::arithmetic_side_effects,
		clippy::indexing_slicing,
		reason = "admission consumes whole packets from the current unit and bounds removals by the bytes held"
	)]
	fn admit(&mut self, index: u128, mut budget: usize) -> (Vec<usize>, Vec<usize>) {
		// Unpadded layout has no exact packet clock until the slot is assembled, so it
		// retains units until their decode instant is behind the opening grid point.
		let mut occupancy: FxHashMap<u16, usize> = FxHashMap::default();
		self.decoding
			.retain(|&(_, decode, _)| decode >= index.saturating_sub(1) * PCR_INTERVAL.as_nanos());
		for &(pid, _, held) in &self.decoding {
			*occupancy.entry(pid).or_default() += held;
		}
		for unit in &self.units {
			*occupancy.entry(unit.pid).or_default() += unit.held;
		}

		// A grid copy of an SI table goes first in its slot, so it takes its PID first: a section
		// admitted ahead of it would go out inside it.
		let mut order: Vec<usize> = (0..self.units.len()).collect();
		order.sort_by_key(|&i| (self.units[i].si.is_none(), self.units[i].due));
		let mut take = vec![0; self.units.len()];
		let mut carried: FxHashMap<u16, usize> = FxHashMap::default();
		let mut stopped: Vec<u16> = Vec::new();
		let mut parted = false;
		let mut admitted = Vec::new();
		let mut holding = self.holding(|i| self.units[i].remaining());
		for i in order {
			let unit = &self.units[i];
			if budget == 0 {
				break;
			}
			if stopped.contains(&unit.pid) || (parted && unit.is_tables()) {
				continue;
			}
			let size = self.buffers.get(&unit.pid).and_then(|buffer| buffer.size);
			let mut n = 0;
			let held = holding.get(&unit.pid).is_some_and(|&seq| seq < unit.seq);
			if !held && self.release(unit) <= index {
				while n < unit.remaining() && budget > 0 {
					let pid = unit.pid_at(unit.sent + n);
					// As padded, tables wait for any others already on their way.
					if (self.transport_buffer(pid) == 0 && held_back(&self.units, i)) || self.si_held(i, pid) {
						break;
					}
					let cap = self
						.buffers
						.get(&pid)
						.map_or(usize::MAX, |buffer| buffer.per_slot(index, self.clock == Some(pid)));
					let count = carried.entry(pid).or_default();
					if *count >= cap {
						break;
					}
					if pid == unit.pid
						&& let Some(size) = size
					{
						let held = occupancy.entry(pid).or_default();
						if *held + PAYLOAD > size {
							break;
						}
						*held += PAYLOAD;
					}
					*count += 1;
					budget -= 1;
					n += 1;
				}
			}
			if n > 0 {
				admitted.push(i);
			}
			if n < unit.remaining() {
				stopped.push(unit.pid);
				parted |= n > 0 && unit.is_tables();
			} else if unit.tables.is_some() {
				take[i] = n;
				holding = self.holding(|j| self.units[j].remaining() - take[j]);
			}
			take[i] = n;
		}

		// What a sized PID took stays in its decoder buffer until the unit decodes.
		for (unit, &n) in self.units.iter_mut().zip(&take) {
			if self.buffers.get(&unit.pid).is_some_and(|buffer| buffer.size.is_some()) {
				unit.held += unit.packets_on(unit.sent..unit.sent + n, unit.pid) * PAYLOAD;
			}
		}
		(take, admitted)
	}
}

#[cfg(test)]
mod test;
