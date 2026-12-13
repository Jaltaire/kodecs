//! The fuzz targets' bodies: `stream` and `split`, which the tests also run over the fixtures,
//! and `kernels`.

pub use crate::decode::{Memory, kernels};
use crate::{
	Decoder, Nalu, NaluHeader, NaluType, Parser, Picture, Pps, SliceHeader, Sps, SpsMetadata, Unit, escape,
	split_annex_b, unescape,
};

/// The raw NAL budget: larger than any level's, so the levels bound what parses.
const MAX_BYTES: usize = 1 << 24;

/// Parses every NAL unit of an Annex B stream, checking that each SPS, PPS, and slice header
/// that parses writes back out to the same values.
pub fn stream(data: &[u8]) {
	let mut parser = Parser::new(MAX_BYTES);
	let mut stream = data;
	while !stream.is_empty() {
		let nal = match Nalu::next(&mut stream, parser.max_nal_bytes()) {
			Ok(Some(nal)) => nal,
			Ok(None) | Err(_) => break,
		};
		let mut raw = vec![nal.header.ref_idc << 5 | nal.header.type_.value()];
		raw.extend_from_slice(nal.payload);
		if nal.header.type_ == NaluType::Sps {
			let _ = SpsMetadata::parse(&raw, MAX_BYTES);
		}
		match parser.parse(&raw) {
			Ok(Unit::Sps(sps)) => {
				assert_eq!(parser.sps(sps.id), Some(&sps), "the SPS is stored");
				self::sps(&sps)
			}
			Ok(Unit::Pps(pps)) => {
				assert_eq!(parser.pps(pps.id), Some(&pps), "the PPS is stored");
				let sps = parser.sps(pps.sps_id).expect("the PPS's SPS");
				let mut check = Parser::new(MAX_BYTES);
				let mut out = Vec::new();
				sps.write(3, &mut out).expect("a parsed SPS writes");
				pps.write(nal.header.ref_idc, &mut out).expect("a parsed PPS writes");
				let mut written = &out[..];
				check.next(&mut written).expect("the SPS reads back");
				assert_eq!(
					check.next(&mut written),
					Ok(Some(Unit::Pps(pps))),
					"the PPS round trips"
				);
			}
			Ok(Unit::Slice {
				nal: parsed,
				header,
				sps,
				pps,
			}) => {
				assert_eq!(parsed, nal.header, "the slice keeps its NAL header");
				slice(nal.header, header, &sps, &pps)
			}
			Ok(Unit::Other(_)) | Err(_) => {}
		}
	}
}

/// A picture as `split` compares it: its tag, size, and cropped planes, and the NAL unit by whose
/// end it was ready.
type Output = (usize, u64, usize, usize, [Vec<u8>; 3]);

/// Decodes an Annex B stream twice, each NAL unit whole and then pushed in pieces split at
/// random, checking that both give the same pictures, each ready by the end of the same unit,
/// and the same error for each unit. A hash of the stream seeds the splits, so every byte of it
/// is the stream's.
pub fn split(data: &[u8]) {
	let mut stream = data;
	let mut seed = data.iter().fold(0x9e37_79b9_7f4a_7c15u64, |s, &b| {
		(s ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
	}) | 1;
	let mut next = move |n: usize| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		(seed % n as u64) as usize
	};
	let mut units = Vec::new();
	while let Ok(Some(unit)) = split_annex_b(&mut stream, MAX_BYTES) {
		units.push(unit);
	}

	let mut whole = Decoder::new();
	let mut pieces = Decoder::new();
	let (mut want, mut got) = (Vec::new(), Vec::new());
	for (index, unit) in units.iter().enumerate() {
		let tag = index as u64;
		let want_result = whole.unit(tag).finish_with(unit);
		drain(&mut whole, index, &mut want);

		let mut got_result = Ok(());
		let mut rest = *unit;
		let mut handle = pieces.unit(tag);
		while !rest.is_empty() {
			// Mostly small pieces, so most macroblocks and headers split.
			let size = 1 + if next(4) == 0 { next(rest.len()) } else { next(8) };
			let (piece, after) = rest.split_at(size.min(rest.len()));
			rest = after;
			got_result = got_result.and(handle.push(piece));
			while let Some(picture) = handle.next_picture() {
				got.push(output(index, picture));
			}
		}
		got_result = got_result.and(handle.finish());
		drain(&mut pieces, index, &mut got);
		assert_eq!(got_result, want_result, "unit {index} fails the same in pieces");
		assert_eq!(got, want, "unit {index} outputs the same pictures in pieces");
	}
	let want_result = whole.flush();
	drain(&mut whole, units.len(), &mut want);
	assert_eq!(pieces.flush(), want_result, "the flush fails the same");
	drain(&mut pieces, units.len(), &mut got);
	assert_eq!(got, want, "the flush outputs the same pictures");
}

/// Takes every picture `decoder` holds ready, as of unit `index`.
fn drain(decoder: &mut Decoder, index: usize, out: &mut Vec<Output>) {
	while let Some(picture) = decoder.next_picture() {
		out.push(output(index, picture));
	}
}

fn output(index: usize, picture: &Picture) -> Output {
	let planes = [0, 1, 2].map(|i| {
		let plane = picture.plane(i);
		let rows = plane.data.len().div_ceil(plane.stride.max(1));
		(0..rows)
			.flat_map(|row| &plane.data[row * plane.stride..(row * plane.stride + plane.width).min(plane.data.len())])
			.copied()
			.collect()
	});
	(index, picture.tag(), picture.width(), picture.height(), planes)
}

fn sps(sps: &Sps) {
	let mut out = Vec::new();
	sps.write(3, &mut out).expect("a parsed SPS writes");
	assert_eq!(
		Sps::parse(&out[4..], MAX_BYTES).as_ref(),
		Ok(sps),
		"the SPS round trips"
	);
}

fn slice(nal: NaluHeader, header: SliceHeader, sps: &Sps, pps: &Pps) {
	let mut out = Vec::new();
	let padding = header
		.write(nal, sps, pps, &mut out)
		.expect("a parsed slice header writes");
	let mut rbsp = unescape(&out[5..], MAX_BYTES).expect("the written header unescapes");
	let bits = 8 + rbsp.len() * 8 - usize::from(padding);
	// Stand-in slice data: a set bit where the padding starts, then the stop bit.
	let last = rbsp.len() - 1;
	match padding {
		0 => rbsp.push(0xc0),
		1 => {
			rbsp[last] |= 1;
			rbsp.push(0x80);
		}
		n => rbsp[last] |= 3 << (n - 2),
	}
	let mut written = vec![out[4]];
	escape(&rbsp, &mut written);

	let mut check = Parser::new(MAX_BYTES);
	let mut sets = Vec::new();
	sps.write(3, &mut sets).expect("a parsed SPS writes");
	pps.write(3, &mut sets).expect("a parsed PPS writes");
	let mut sets = &sets[..];
	check.next(&mut sets).expect("the SPS reads back");
	check.next(&mut sets).expect("the PPS reads back");
	match check.parse(&written) {
		Ok(Unit::Slice { header: reparsed, .. }) => {
			assert_eq!(reparsed.header_bit_size, bits, "the header ends where the writer says");
			// An unneeded override or weight flag in the input changes the size, not the values.
			let without_size = |mut h: SliceHeader| {
				h.header_bit_size = 0;
				h
			};
			assert_eq!(
				without_size(reparsed),
				without_size(header),
				"the slice header round trips"
			);
		}
		other => panic!("the written slice header reads back: {other:?}"),
	}
}

#[cfg(test)]
mod tests {
	/// Every fixture parses whole, and round trips.
	#[test]
	fn fixtures() {
		for name in super::super::tests::FIXTURES {
			let data = std::fs::read(format!(
				"{}/tests/data/{name}",
				std::env::var("CARGO_MANIFEST_DIR").unwrap()
			))
			.unwrap();
			super::stream(&data);
		}
	}

	/// Every fixture decodes the same pushed in pieces as whole, under a few splits.
	#[test]
	fn fixtures_split() {
		for name in super::super::tests::FIXTURES {
			let data = std::fs::read(format!(
				"{}/tests/data/{name}",
				std::env::var("CARGO_MANIFEST_DIR").unwrap()
			))
			.unwrap();
			// Leading zero bytes change the hash, and so the splits, not the stream.
			for zeros in 0..4 {
				let mut input = vec![0; zeros];
				input.extend_from_slice(&data);
				super::split(&input);
			}
		}
	}

	/// Replays the inputs committed under `fuzz/regressions/stream/` and `split/`, so a crash
	/// the fuzzer found stays fixed on the stable toolchain.
	#[test]
	fn regressions() {
		replay("stream", super::stream);
		replay("split", super::split);
	}

	fn replay(target: &str, run: fn(&[u8])) {
		let dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
			.join("fuzz/regressions")
			.join(target);
		// The published crate leaves out `fuzz/`. Skip only a missing directory, so an unreadable
		// one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			return;
		}
		for entry in std::fs::read_dir(&dir).expect("could not read the regression directory") {
			let path = entry.expect("could not read the regression directory").path();
			run(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
