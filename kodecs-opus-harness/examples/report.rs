//! Prints how every implementation compares to the C libopus release it ports, as Markdown:
//! decodes of moq-audio's streams under each loss pattern, RFC 8251's vectors under
//! `opus_compare`, and encodes of the same input.
//!
//! Run with `cargo run --release -p kodecs-opus-harness --example report` after `just fetch`.

use kodecs_opus_harness::stream::SPECS;
use kodecs_opus_harness::{Diff, Implementation, Pattern, Version, decode, vectors};

/// Kodecs Opus against the release it ports.
const ENCODE_PAIRS: [(Implementation, Version); 1] = [(Implementation::KodecsOpus, Version::V1_6_1)];

const DECODE_PAIRS: [(Implementation, Version); 1] = [(Implementation::KodecsOpus, Version::V1_6_1)];

fn main() {
	let streams: Vec<_> = SPECS.iter().map(|spec| spec.reference()).collect();

	println!("## Decoding moq-audio's streams\n");
	println!("Each cell is bit-exact, or how many samples differ and the SNR against the reference.\n");
	for (implementation, version) in DECODE_PAIRS {
		println!("### {implementation} against libopus {version}\n");
		println!(
			"| stream | {} |",
			Pattern::ALL.map(|pattern| pattern.to_string()).join(" | ")
		);
		println!("|---|{}", "---|".repeat(Pattern::ALL.len()));
		for stream in &streams {
			let channels = stream.mapping.table.len();
			let cells = Pattern::ALL.map(|pattern| {
				let config = stream.decoder(0);
				let reference = Implementation::Libopus(version)
					.decoder(&config)
					.and_then(|mut decoder| decode(decoder.as_mut(), channels, &stream.packets, pattern));
				let actual = implementation
					.decoder(&config)
					.and_then(|mut decoder| decode(decoder.as_mut(), channels, &stream.packets, pattern));
				match (reference, actual) {
					(Ok(reference), Ok(actual)) => cell(&Diff::new(&reference, &actual)),
					(reference, actual) => format!("reference {:?}, actual {:?}", reference.err(), actual.err()),
				}
			});
			println!("| {} | {} |", stream.spec, cells.join(" | "));
		}
		println!();
	}

	println!("## RFC 8251 test vectors\n");
	println!("`opus_compare` quality is the better of the vector's two references.\n");
	// Created here and private, so it fails rather than write through anything already at the
	// path, and no other user reads or swaps the decodes in it.
	let scratch = std::env::temp_dir().join(format!("kodecs-opus-report-{}", std::process::id()));
	#[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets the directory's mode"))]
	let mut builder = std::fs::DirBuilder::new();
	#[cfg(unix)]
	std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
	builder.create(&scratch).unwrap();
	for (implementation, version) in DECODE_PAIRS {
		println!("### {implementation} against libopus {version}\n");
		println!(
			"| vector | mono opus_compare | mono against {version} | stereo opus_compare | stereo against {version} |"
		);
		println!("|---|---|---|---|---|");
		for number in 1..=vectors::COUNT {
			let mut cells = Vec::new();
			for channels in [1, 2] {
				let actual = vectors::decode(implementation, number, channels).unwrap().pcm;
				let verdict = vectors::compare(number, channels, &vectors::to_i16(&actual), &scratch, true);
				let quality = verdict.quality.map_or("-".into(), |quality| format!("{quality:.1}%"));
				cells.push(format!("{} {quality}", if verdict.pass { "pass" } else { "FAIL" }));
				let reference = vectors::decode(Implementation::Libopus(version), number, channels)
					.unwrap()
					.pcm;
				cells.push(cell(&Diff::new(&reference, &actual)));
			}
			println!("| {number:02} | {} |", cells.join(" | "));
		}
		println!();
	}
	std::fs::remove_dir(&scratch).unwrap();

	println!("## Encoding moq-audio's settings\n");
	println!("Packets identical to the reference's, of all the stream's packets.\n");
	println!(
		"| stream | {} |",
		ENCODE_PAIRS
			.map(|(implementation, version)| format!("{implementation} vs {version}"))
			.join(" | ")
	);
	println!("|---|{}", "---|".repeat(ENCODE_PAIRS.len()));
	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let cells = ENCODE_PAIRS.map(|(implementation, version)| {
			let reference = spec.encode(Implementation::Libopus(version)).unwrap();
			match spec.encode(implementation) {
				Ok(actual) => {
					let same = reference
						.packets
						.iter()
						.zip(&actual.packets)
						.filter(|(a, b)| a == b)
						.count();
					let first = reference.packets.iter().zip(&actual.packets).position(|(a, b)| a != b);
					match first {
						None => format!("{same}/{} exact", reference.packets.len()),
						Some(first) => format!("{same}/{}, first differs at {first}", reference.packets.len()),
					}
				}
				Err(err) => format!("{err}"),
			}
		});
		println!("| {spec} | {} |", cells.join(" | "));
	}
}

fn cell(diff: &Diff) -> String {
	if diff.exact() {
		"exact".into()
	} else {
		format!("{} differ, {:.0} dB", diff.differing, diff.snr)
	}
}
