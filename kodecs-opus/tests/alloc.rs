//! Decoding allocates nothing after the decoder is built: not on the first packet, not on a
//! longer packet after a shorter one, not when concealing a loss, and not to 16 bits.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use kodecs_opus::{Application, Decoder, Encoder, Mapping, Signal, packet};

/// Counts this thread's allocations, so tests on other threads don't disturb the count.
struct Counting;

thread_local! {
	static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call forwards to `System` unchanged; the count is a side effect.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		ALLOCATIONS.with(|count| count.set(count.get() + 1));
		// SAFETY: the caller upholds `alloc`'s contract, which `System` shares.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: `ptr` came from `alloc` above, which is `System`'s.
		unsafe { System.dealloc(ptr, layout) }
	}

	unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
		ALLOCATIONS.with(|count| count.set(count.get() + 1));
		// SAFETY: `ptr` came from `System`, and the caller upholds `realloc`'s contract.
		unsafe { System.realloc(ptr, layout, size) }
	}
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocations<T>(f: impl FnOnce() -> T) -> (T, usize) {
	let before = ALLOCATIONS.with(Cell::get);
	let result = f();
	(result, ALLOCATIONS.with(Cell::get) - before)
}

const RATE: u32 = 48_000;

/// `ms` of a chord in `channels` interleaved channels, starting at sample `offset`.
fn tone(channels: usize, ms: usize, offset: usize) -> Vec<f32> {
	let samples = RATE as usize * ms / 1000;
	(offset..offset + samples)
		.flat_map(|i| {
			let t = i as f32 / RATE as f32;
			let s = 0.3 * (t * 440.0 * std::f32::consts::TAU).sin() + 0.2 * (t * 1250.0 * std::f32::consts::TAU).sin();
			std::iter::repeat_n(s, channels)
		})
		.collect()
}

/// `count` consecutive packets of `ms` each, coded as `signal` at `bitrate`.
fn encode(channels: u8, signal: Signal, bitrate: u32, ms: usize, count: usize) -> Vec<Vec<u8>> {
	let mut encoder = Encoder::new(RATE, channels, Application::Audio).unwrap();
	encoder.set_signal(signal).unwrap();
	encoder.set_bitrate(bitrate).unwrap();
	let samples = RATE as usize * ms / 1000;
	(0..count)
		.map(|i| {
			let mut packet = vec![0; 1275 * 6];
			let len = encoder
				.encode_float(&tone(channels.into(), ms, i * samples), &mut packet)
				.unwrap();
			packet.truncate(len);
			packet
		})
		.collect()
}

/// Append a frame length as Opus packets code it (RFC 6716 §3.2.1).
fn push_size(out: &mut Vec<u8>, size: usize) {
	if size < 252 {
		out.push(size as u8);
	} else {
		let first = 252 + (size & 3);
		out.extend([first as u8, ((size - first) / 4) as u8]);
	}
}

/// `packet` reframed as a self-delimited code 3 packet (RFC 6716 Appendix B).
fn self_delimited(packet: &[u8]) -> Vec<u8> {
	let sizes = packet::frame_sizes(packet).unwrap();
	assert!(
		packet[0] & 3 != 3 || packet[1] & 0x40 == 0,
		"padded packets are not reframed"
	);
	let payload = &packet[packet.len() - sizes.iter().sum::<usize>()..];
	let mut out = vec![packet[0] | 3, 0x80 | sizes.len() as u8];
	for &size in &sizes {
		push_size(&mut out, size);
	}
	out.extend_from_slice(payload);
	out
}

/// One stereo stream then one mono stream, each `ms` long, as a multistream packet.
fn surround(stereo: &[u8], mono: &[u8]) -> Vec<u8> {
	let mut packet = self_delimited(stereo);
	packet.extend_from_slice(mono);
	packet
}

#[test]
fn decoding_allocates_nothing() {
	let mapping = Mapping {
		streams: 2,
		coupled: 1,
		table: vec![0, 1, 2],
	};
	// CELT, SILK, and hybrid, from a 10 ms packet up to the longest, 120 ms.
	let short = surround(
		&encode(2, Signal::Music, 128_000, 10, 1)[0],
		&encode(1, Signal::Music, 64_000, 10, 1)[0],
	);
	let mut packets = vec![short.clone()];
	for (signal, bitrate, ms) in [
		(Signal::Music, 128_000, 20),
		(Signal::Voice, 16_000, 60),
		(Signal::Voice, 32_000, 20),
		(Signal::Music, 96_000, 120),
	] {
		let stereo = encode(2, signal, bitrate, ms, 3);
		let mono = encode(1, signal, bitrate / 2, ms, 3);
		packets.extend(stereo.iter().zip(&mono).map(|(stereo, mono)| surround(stereo, mono)));
	}

	let mut pcm = vec![0.0; 5760 * 3];
	let mut decoder = Decoder::new(RATE, &mapping).unwrap();
	let (samples, count) = allocations(|| decoder.decode_float(&short, &mut pcm));
	assert_eq!(samples.unwrap(), 480);
	assert_eq!(count, 0, "the first packet allocated");

	for packet in &packets {
		let (samples, count) = allocations(|| decoder.decode_float(packet, &mut pcm));
		samples.unwrap();
		assert_eq!(count, 0, "a {}-byte packet allocated", packet.len());
	}
	let (samples, count) = allocations(|| decoder.decode_float(&[], &mut pcm));
	assert_eq!(samples.unwrap(), 5760);
	assert_eq!(count, 0, "concealment allocated");

	// 16-bit output, soft clipped, converts through the same buffers.
	let mut fixed = vec![0; 5760 * 3];
	for packet in &packets {
		let (samples, count) = allocations(|| decoder.decode(packet, &mut fixed));
		samples.unwrap();
		assert_eq!(count, 0, "a {}-byte packet allocated decoding to 16 bits", packet.len());
	}

	// A mono or stereo decoder, built with the longest packet still to come.
	let mut decoder = Decoder::new(RATE, &Mapping::family0(2).unwrap()).unwrap();
	for packet in encode(2, Signal::Music, 96_000, 120, 2) {
		let (samples, count) = allocations(|| decoder.decode_float(&packet, &mut pcm));
		assert_eq!(samples.unwrap(), 5760);
		assert_eq!(count, 0, "a stereo packet allocated");
	}
}
