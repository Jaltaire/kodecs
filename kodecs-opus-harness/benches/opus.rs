//! What each Opus implementation costs to decode and encode moq-audio's streams.
//!
//! Each case is `<implementation>/<stream>`, and one call codes the whole stream, so each item
//! is a millisecond of audio. `swole sim` counts instructions, which compare across
//! implementations on one host. `libopus-1.6.1` is the scalar reference kodecs-opus matches bit
//! for bit; `libopus-1.6.1-simd` is the same release with SIMD and runtime CPU detection, as it
//! ships, the bar for kodecs-opus's speed.
//!
//! Run with `cargo bench -p kodecs-opus-harness --bench opus` after `just fetch`.

use std::fmt;

use kodecs_opus_harness::stream::{SPECS, Spec};
use kodecs_opus_harness::{Decode, Encode, Implementation, MAX_FRAME};
use swole::bench;

#[derive(Clone, Copy)]
struct Case {
	implementation: Implementation,
	spec: &'static Spec,
}

impl fmt::Display for Case {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}/{}", self.implementation, self.spec)
	}
}

impl Case {
	fn millis(self) -> usize {
		self.spec.seconds * 1000
	}
}

/// Each implementation on each of `streams`, skipping what it cannot code.
fn cases(streams: &[&str], encode: bool) -> Vec<Case> {
	let mut cases = Vec::new();
	for spec in SPECS.iter().filter(|spec| streams.contains(&spec.name)) {
		for &implementation in Implementation::ALL {
			// The scalar tier is checked, not timed; and only C libopus encodes surround.
			if implementation == Implementation::KodecsOpusScalar
				|| (encode && spec.encoder.channels > 2 && implementation == Implementation::KodecsOpus)
			{
				continue;
			}
			cases.push(Case { implementation, spec });
		}
	}
	cases
}

fn decode_cases() -> Vec<Case> {
	cases(&["silk-wb", "hybrid-fb", "celt-fb-stereo", "surround-5.1"], false)
}

fn encode_cases() -> Vec<Case> {
	cases(&["silk-wb", "hybrid-fb", "celt-fb-stereo"], true)
}

struct Decoding {
	decoder: Box<dyn Decode>,
	packets: Vec<Vec<u8>>,
	pcm: Vec<f32>,
}

fn decoding(case: Case) -> Decoding {
	let stream = case.spec.reference();
	let decoder = case.implementation.decoder(&stream.decoder(0)).unwrap();
	Decoding {
		decoder,
		pcm: vec![0.0; MAX_FRAME * stream.mapping.table.len()],
		packets: stream.packets.clone(),
	}
}

fn reset_decoder(input: &mut Decoding) {
	input.decoder.reset().unwrap();
}

#[bench(args = decode_cases(), setup = decoding, before = reset_decoder, items = Case::millis)]
fn decode(input: &mut Decoding) -> usize {
	let mut samples = 0;
	for packet in &input.packets {
		samples += input.decoder.decode(packet, &mut input.pcm).unwrap();
	}
	samples
}

struct Encoding {
	encoder: Box<dyn Encode>,
	pcm: Vec<f32>,
	frame: usize,
	packet: Vec<u8>,
}

fn encoding(case: Case) -> Encoding {
	Encoding {
		encoder: case.implementation.encoder(&case.spec.encoder).unwrap(),
		pcm: case.spec.pcm(),
		frame: case.spec.frame * usize::from(case.spec.encoder.channels),
		packet: vec![0; 1275 * 6],
	}
}

fn reset_encoder(input: &mut Encoding) {
	input.encoder.reset().unwrap();
}

#[bench(args = encode_cases(), setup = encoding, before = reset_encoder, items = Case::millis)]
fn encode(input: &mut Encoding) -> usize {
	let mut bytes = 0;
	for frame in input.pcm.chunks_exact(input.frame) {
		bytes += input.encoder.encode(frame, &mut input.packet).unwrap();
	}
	bytes
}

fn main() {
	// `cargo test --all-targets` runs this target too, with neither `--bench` (which `cargo
	// bench` passes) nor the variables `swole` sets; coding every stream there would only
	// repeat the tests, slowly.
	let runner = ["SWOLE_LIST", "SWOLE_BENCH"]
		.iter()
		.any(|var| std::env::var_os(var).is_some());
	if runner || std::env::args().any(|arg| arg == "--bench") {
		swole::main();
	}
}
