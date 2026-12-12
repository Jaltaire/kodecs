use super::super::fixture::{Flags, Mux};
use super::*;

const CLOCK: u16 = 0x1ff;
const VIDEO: u16 = 0x100;
/// 40 ms of program clock, in 27 MHz ticks.
const FRAME: u64 = PCR_HZ / 25;
/// The step the issue's contribution took, in 27 MHz ticks.
const SWITCH: u64 = 16_844 * PCR_HZ + PCR_HZ / 2;

/// Judge each packet of `ts` and route it, as an import does, with `timed` the PIDs that
/// carry timestamped PES. Returns the first restart.
fn judge(ts: &[u8], timed: &[u16]) -> Option<Step> {
	let mut demux = Demux::default();
	demux.push(ts, std::time::Instant::now().into());
	let mut steps = Steps::default();
	let timed = |pid| timed.contains(&pid);
	let routes = Routes {
		pcr_pid: Some(CLOCK),
		timed: &timed,
		now: None,
		identity: None,
		pmt: None,
		program: None,
		listed: &HashMap::new(),
	};
	loop {
		match steps.judge(&demux, &routes) {
			Verdict::Restart(step) => return Some(step),
			Verdict::Hold => return None,
			Verdict::Route => demux.next()?,
		};
	}
}

/// A video PES at `pts` (90 kHz), with a short body.
fn pes_bytes(pts: u64) -> Vec<u8> {
	let mut pes = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
	pes.extend_from_slice(&[
		0x21 | ((pts >> 29) & 0x0e) as u8,
		(pts >> 22) as u8,
		0x01 | ((pts >> 14) & 0xfe) as u8,
		(pts >> 7) as u8,
		0x01 | ((pts << 1) & 0xfe) as u8,
	]);
	pes.extend_from_slice(&[0xaa; 32]);
	pes
}

/// One packet on `pid` carrying `payload`, padded with adaptation stuffing as a muxer does.
fn ts(cc: &mut u8, pid: u16, start: bool, payload: &[u8]) -> [u8; 188] {
	let mut pkt = [0xff; 188];
	pkt[..3].copy_from_slice(&[0x47, u8::from(start) << 6 | (pid >> 8) as u8, pid as u8]);
	pkt[3] = 0x30 | *cc;
	pkt[4] = (183 - payload.len()) as u8;
	pkt[5] = 0x00;
	pkt[188 - payload.len()..].copy_from_slice(payload);
	*cc = (*cc + 1) & 0x0f;
	pkt
}

/// One PES start on `pid` with `pts` (90 kHz), its header split at each of `splits` across
/// packets. The packet holding fragment `repeat` is sent twice, as ISO 13818-1 allows a
/// retransmission.
fn pes(cc: &mut u8, pid: u16, pts: u64, splits: &[usize], repeat: Option<usize>) -> Vec<u8> {
	let pes = pes_bytes(pts);
	let bounds: Vec<usize> = std::iter::once(0)
		.chain(splits.iter().copied())
		.chain(std::iter::once(pes.len()))
		.collect();
	let mut out = Vec::new();
	for (i, range) in bounds.windows(2).enumerate() {
		let pkt = ts(cc, pid, i == 0, &pes[range[0]..range[1]]);
		out.extend_from_slice(&pkt);
		if repeat == Some(i) {
			out.extend_from_slice(&pkt);
		}
	}
	out
}

/// A second of the clock and the video on it, from `start` (27 MHz).
fn second(mux: &mut Mux, cc: &mut u8, start: u64, video: bool) {
	for frame in 0..25 {
		let clock = (start + frame * FRAME) % PCR_WRAP;
		mux.packet(CLOCK, Flags::pcr(clock));
		if video {
			mux.out
				.extend(pes(cc, VIDEO, (clock / 300 + 9_000) % PTS_WRAP, &[7], None));
		}
	}
}

/// A program clock stepping with no stream to step with it, such as one corrupt PCR in a
/// program whose streams are idle, is not another source.
#[test]
fn a_clock_alone_does_not_restart() {
	let (mut mux, mut cc) = (Mux::default(), 0);
	second(&mut mux, &mut cc, PCR_HZ, false);
	second(&mut mux, &mut cc, PCR_WRAP + 2 * PCR_HZ - SWITCH, false);
	assert_eq!(judge(&mux.out, &[VIDEO]), None);
}

/// A retransmitted fragment of a split PES header is ignored, as the import ignores it, so
/// it cannot read as the stream stepping with a lone PCR glitch.
#[test]
fn a_repeated_header_fragment_does_not_step() {
	let (mut mux, mut cc) = (Mux::default(), 0);
	mux.packet(CLOCK, Flags::pcr(PCR_HZ));
	mux.out.extend(pes(&mut cc, VIDEO, 90_000, &[7], None));
	// One corrupt PCR, then the next frame on time, its PTS 93,600 split after its first byte
	// and the next two. Joining the repeat would read `21 00 05 00 05`, PTS 65,538: back.
	mux.packet(CLOCK, Flags::pcr(PCR_WRAP + PCR_HZ + FRAME - SWITCH));
	mux.out.extend(pes(&mut cc, VIDEO, 93_600, &[10, 12], Some(1)));
	second(&mut mux, &mut cc, PCR_HZ + 2 * FRAME, true);
	assert_eq!(judge(&mux.out, &[VIDEO]), None);
}

/// A PES start abandons the header begun before it, as the import's does, so the new PES's
/// body cannot complete the old header and read as a stream stepping with a lone PCR glitch.
#[test]
fn a_pes_start_abandons_the_header_begun() {
	let (mut mux, mut cc) = (Mux::default(), 0);
	mux.packet(CLOCK, Flags::pcr(PCR_HZ));
	mux.out.extend(pes(&mut cc, VIDEO, 90_000, &[7], None));
	// A PES start cut short after nine bytes, then a whole one at PTS 93,600.
	mux.out.extend(ts(&mut cc, VIDEO, true, &pes_bytes(90_000)[..9]));
	mux.out.extend(ts(&mut cc, VIDEO, true, &pes_bytes(93_600)));
	// One corrupt PCR, then a body that, joined to the cut-short header, reads PTS 65,538: back.
	mux.packet(CLOCK, Flags::pcr(PCR_WRAP + PCR_HZ + FRAME - SWITCH));
	mux.out
		.extend(ts(&mut cc, VIDEO, false, &[0x21, 0x00, 0x05, 0x00, 0x05]));
	second(&mut mux, &mut cc, PCR_HZ + 2 * FRAME, true);
	assert_eq!(judge(&mux.out, &[VIDEO]), None);
}

/// Junk before the switch, such as a torn packet at the splice, makes the framer resync onto
/// the packet that shows the step, past the cursor. The look-ahead reads on from that
/// packet, not from the junk, so the switch is still judged whole.
#[test]
fn a_resync_before_the_step_reads_on_from_it() {
	let (mut mux, mut cc) = (Mux::default(), 0);
	second(&mut mux, &mut cc, PCR_HZ, true);
	mux.out.extend_from_slice(&[0x00; 5]);
	second(&mut mux, &mut cc, PCR_WRAP + 2 * PCR_HZ - SWITCH, true);
	let Some(Step::Rewind { by, flagged: false }) = judge(&mux.out, &[VIDEO]) else {
		panic!("the switch was missed");
	};
	assert!(
		by.abs_diff(Duration::from_millis(16_844_460)) < Duration::from_millis(100),
		"{by:?}"
	);
}

/// A PES header split across packets still times its stream, so the switch is seen.
#[test]
fn a_split_pes_header_steps_with_the_clock() {
	let (mut mux, mut cc) = (Mux::default(), 0);
	second(&mut mux, &mut cc, PCR_HZ, true);
	second(&mut mux, &mut cc, PCR_WRAP + 2 * PCR_HZ - SWITCH, true);
	let Some(Step::Rewind { by, flagged: false }) = judge(&mux.out, &[VIDEO]) else {
		panic!("the switch was missed");
	};
	assert!(
		by.abs_diff(Duration::from_millis(16_844_460)) < Duration::from_millis(100),
		"{by:?}"
	);
}
