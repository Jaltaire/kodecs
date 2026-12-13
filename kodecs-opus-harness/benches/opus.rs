//! What each Opus implementation costs to decode and encode moq-audio's streams.
//!
//! Each case is `<implementation>/<stream>`, then `/loss` for a decode that conceals bursts of
//! lost packets or `/<rate>k` for one resampled below 48 kHz, and one call codes the whole
//! stream, so each item is a millisecond of audio. `swole sim` counts instructions, which compare across
//! implementations on one host. `libopus-1.6.1` is the scalar reference kodecs-opus matches bit
//! for bit; `libopus-1.6.1-simd` is the same release with SIMD and runtime CPU detection, as it
//! ships, the bar for kodecs-opus's speed.
//!
//! Run with `cargo bench -p kodecs-opus-harness --bench opus` after `just fetch`.

use std::fmt;

use kodecs_opus_harness::stream::{SPECS, Spec};
use kodecs_opus_harness::{Decode, DecoderConfig, Encode, Implementation, MAX_FRAME, Pattern};
use swole::bench;

/// How a decode case differs from playing its stream clean at 48 kHz.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
	Clean,
	/// Runs of packets lost and concealed ([`Pattern::Burst`]).
	Loss,
	/// Output resampled to this rate.
	Rate(u32),
}

#[derive(Clone, Copy)]
struct Case {
	implementation: Implementation,
	spec: &'static Spec,
	variant: Variant,
}

impl fmt::Display for Case {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}/{}", self.implementation, self.spec)?;
		match self.variant {
			Variant::Clean => Ok(()),
			Variant::Loss => f.write_str("/loss"),
			Variant::Rate(rate) => write!(f, "/{}k", rate / 1000),
		}
	}
}

impl Case {
	/// Milliseconds in the whole frames the stream codes, which a frame that does not divide
	/// its input leaves short of its length.
	fn millis(self) -> usize {
		let rate = self.spec.encoder.sample_rate as usize;
		self.spec.seconds * rate / self.spec.frame * self.spec.frame * 1000 / rate
	}
}

/// Each implementation on each of `streams` as `variant`, skipping what it cannot code.
fn cases(streams: &[&str], variant: Variant, encode: bool) -> Vec<Case> {
	let mut cases = Vec::new();
	for spec in SPECS.iter().filter(|spec| streams.contains(&spec.name)) {
		for &implementation in Implementation::ALL {
			// The scalar tier is checked, not timed; and only C libopus encodes surround.
			if implementation == Implementation::KodecsOpusScalar
				|| (encode && spec.encoder.channels > 2 && implementation == Implementation::KodecsOpus)
			{
				continue;
			}
			cases.push(Case {
				implementation,
				spec,
				variant,
			});
		}
	}
	cases
}

/// Every mode, mono and stereo; DTX; the tuning that classifies its own input; and frames of
/// 2.5 to 60 ms.
const STREAMS: &[&str] = &[
	"silk-wb",
	"silk-wb-stereo",
	"silk-wb-60ms",
	"silk-dtx",
	"hybrid-fb",
	"hybrid-fb-stereo",
	"celt-fb",
	"celt-fb-stereo",
	"celt-2.5ms",
	"celt-10ms",
	"celt-40ms",
	"celt-auto",
];

fn decode_cases() -> Vec<Case> {
	let mut all = cases(STREAMS, Variant::Clean, false);
	all.extend(cases(&["surround-5.1"], Variant::Clean, false));
	all.extend(cases(&["silk-wb", "hybrid-fb", "celt-fb-stereo"], Variant::Loss, false));
	for rate in [8_000, 16_000, 24_000] {
		all.extend(cases(&["hybrid-fb", "celt-fb-stereo"], Variant::Rate(rate), false));
	}
	all
}

fn encode_cases() -> Vec<Case> {
	cases(STREAMS, Variant::Clean, true)
}

struct Decoding {
	decoder: Box<dyn Decode>,
	packets: Vec<Vec<u8>>,
	pattern: Pattern,
	channels: usize,
	pcm: Vec<f32>,
}

fn decoding(case: Case) -> Decoding {
	let stream = case.spec.reference();
	let config = DecoderConfig {
		sample_rate: match case.variant {
			Variant::Rate(rate) => rate,
			Variant::Clean | Variant::Loss => 48_000,
		},
		..stream.decoder(0)
	};
	let channels = config.mapping.table.len();
	Decoding {
		decoder: case.implementation.decoder(&config).unwrap(),
		pattern: match case.variant {
			Variant::Loss => Pattern::Burst,
			Variant::Clean | Variant::Rate(_) => Pattern::Clean,
		},
		channels,
		pcm: vec![0.0; MAX_FRAME * channels],
		packets: stream.packets.clone(),
	}
}

fn reset_decoder(input: &mut Decoding) {
	input.decoder.reset().unwrap();
}

/// A lost packet conceals as many samples as the last one held, as moq-audio does.
#[bench(args = decode_cases(), setup = decoding, before = reset_decoder, items = Case::millis)]
fn decode(input: &mut Decoding) -> usize {
	let (mut samples, mut last) = (0, 0);
	for (index, packet) in input.packets.iter().enumerate() {
		samples += if input.pattern.lost(index) {
			input
				.decoder
				.decode(&[], &mut input.pcm[..last * input.channels])
				.unwrap()
		} else {
			last = input.decoder.decode(packet, &mut input.pcm).unwrap();
			last
		};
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
	// `just test`'s `cargo test --bench '*'` runs this target too, with neither `--bench` (which
	// `cargo bench` passes) nor the variables `swole` sets; coding every stream there would only
	// repeat the tests, slowly.
	let runner = ["SWOLE_LIST", "SWOLE_BENCH"]
		.iter()
		.any(|var| std::env::var_os(var).is_some());
	if runner || std::env::args().any(|arg| arg == "--bench") {
		swole::main();
	}
}
