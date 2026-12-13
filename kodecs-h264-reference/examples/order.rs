//! Prints `kodecs-h264-harness/order.txt`: each conformance stream's output order as FFmpeg
//! outputs it, which `tests/conformance.rs`'s `ffmpeg` test then holds every decoder to:
//! `nix develop .#reference --command cargo run -p kodecs-h264-reference --example order`.

use kodecs_h264_harness::conformance::{self, Archive};
use kodecs_h264_harness::{Decoder, access_units};
use kodecs_h264_reference::ffmpeg::Ffmpeg;

fn main() {
	println!("# Each conformance stream's output order, as FFmpeg outputs it: every picture's access unit,");
	println!("# counted from 0 in decoding order, where `a-b` lists `a` to `b`. Regenerate with");
	println!("# kodecs-h264-reference's `order` example; its `ffmpeg` conformance test checks it.");
	for stream in conformance::streams() {
		let archive = Archive::open(stream).expect("the archive opens");
		let bitstream = archive.bitstream().expect("the archive holds the bitstream");
		let units = access_units(&bitstream, true).expect("the stream splits");
		let mut decoder = Ffmpeg::new().expect("FFmpeg opens");
		let mut order = Vec::new();
		let mut drain = |decoder: &mut Ffmpeg| {
			while let Some(picture) = decoder.receive().expect("FFmpeg decodes") {
				order.push(picture.id);
			}
		};
		for (id, au) in units.iter(&bitstream).enumerate() {
			decoder.send(au, id as u64).expect("FFmpeg decodes");
			drain(&mut decoder);
		}
		decoder.flush().expect("FFmpeg flushes");
		drain(&mut decoder);
		println!("{} {}", stream.name, runs(&order));
	}
}

/// `order` with each run of consecutive ids written `a-b`.
fn runs(order: &[u64]) -> String {
	let mut tokens = Vec::new();
	let mut rest = order;
	while let Some(&first) = rest.first() {
		let len = rest.iter().zip(first..).take_while(|(id, want)| **id == *want).count();
		let last = first + len as u64 - 1;
		tokens.push(if len == 1 {
			first.to_string()
		} else {
			format!("{first}-{last}")
		});
		rest = &rest[len..];
	}
	tokens.join(" ")
}
