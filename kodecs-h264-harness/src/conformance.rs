//! The ITU-T H.264.1 conformance streams in kodecs-h264's scope, and checking a decoder's output
//! against their reference output bit for bit.
//!
//! The archives are listed by URL and sha256 in `/inputs.txt` rather than committed, and
//! `just fetch` downloads them into the shared input cache.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use crate::{AccessUnits, Decoder, Error, Result, access_units, inputs};

#[cfg(test)]
mod test;

/// One conformance stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stream {
	/// The stream's name, its archive's on the ITU's conformance site, such as `BA1_Sony_D`.
	pub name: &'static str,
	/// The bitstream's name in the archive.
	pub bitstream: &'static str,
	/// The reference output's name in the archive: every picture, in output order, as I420.
	pub reference: &'static str,
}

impl Stream {
	/// Each output picture's access unit, counted from 0 in decoding order, in output order, as
	/// FFmpeg outputs them: the stream's line in `order.txt`, where `a-b` lists `a` to `b`.
	pub fn order(&self) -> Vec<usize> {
		let name = self.name;
		let line = include_str!("../order.txt")
			.lines()
			.find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
			.unwrap_or_else(|| panic!("order.txt has a line for {name}"));
		let number = |text: &str| -> usize {
			text.parse()
				.unwrap_or_else(|_| panic!("order.txt's {name} line holds numbers, not {text:?}"))
		};
		let order: Vec<usize> = line
			.split_whitespace()
			.flat_map(|token| match token.split_once('-') {
				Some((first, last)) => number(first)..=number(last),
				None => number(token)..=number(token),
			})
			.collect();
		// A permutation of 0..N, so matching it exactly makes the output ids a bijection.
		let mut seen = vec![false; order.len()];
		for &id in &order {
			let seen = seen.get_mut(id).filter(|seen| !**seen);
			*seen.unwrap_or_else(|| panic!("order.txt's {name} line lists {id} twice or past its end")) = true;
		}
		order
	}
}

/// Every conformance stream in scope: progressive, 8-bit, 4:2:0, up to High profile, with one
/// slice group.
pub fn streams() -> Vec<Stream> {
	include_str!("../conformance.txt")
		.lines()
		.filter(|line| !line.is_empty() && !line.starts_with('#'))
		.map(|line| {
			let mut fields = line.split_whitespace();
			let mut next = || fields.next().expect("conformance.txt lines have three fields");
			Stream {
				name: next(),
				bitstream: next(),
				reference: next(),
			}
		})
		.collect()
}

/// The stream named `name`.
pub fn stream(name: &str) -> Option<Stream> {
	streams().into_iter().find(|stream| stream.name == name)
}

/// A conformance archive.
#[derive(Debug, Clone)]
pub struct Archive {
	/// The stream it holds.
	pub stream: Stream,
	/// Where it is kept.
	pub path: PathBuf,
}

impl Archive {
	/// Opens `stream`'s archive, input `h264-<name>`, where `just fetch` downloaded it.
	pub fn open(stream: Stream) -> Result<Self> {
		let path = inputs::find(&format!("h264-{}", stream.name))?.file("archive.zip")?;
		Ok(Self { stream, path })
	}

	/// The bitstream.
	pub fn bitstream(&self) -> Result<Vec<u8>> {
		self.read(self.stream.bitstream)
	}

	/// The reference output: every picture, in output order, as I420.
	pub fn reference(&self) -> Result<Vec<u8>> {
		self.read(self.stream.reference)
	}

	/// Decodes the bitstream with `decoder`, failing on the first picture that differs from the
	/// reference output or is tagged with another access unit's id than `Stream::order` lists,
	/// and returns how many pictures matched.
	pub fn check(&self, decoder: &mut dyn Decoder) -> Result<usize> {
		let stream = self.bitstream()?;
		let units = access_units(&stream, true)?;
		let order = self.stream.order();
		assert_eq!(
			order.len(),
			units.0.len(),
			"order.txt lists a picture for each of {}'s access units",
			self.stream.name
		);
		self.entry(self.stream.reference, |reference| {
			Ok(compare(
				&stream,
				&units,
				&order,
				decoder,
				&mut BufReader::new(reference),
			))
		})?
	}

	fn read(&self, name: &str) -> Result<Vec<u8>> {
		let mut bytes = Vec::new();
		self.entry(name, |entry| entry.read_to_end(&mut bytes).map(drop))?;
		Ok(bytes)
	}

	fn entry<T>(
		&self,
		name: &str,
		read: impl FnOnce(&mut zip::read::ZipFile<'_, File>) -> std::io::Result<T>,
	) -> Result<T> {
		let zip = |source| Error::Zip {
			path: self.path.clone(),
			source,
		};
		let file = File::open(&self.path).map_err(|source| io(&self.path, source))?;
		let mut archive = zip::ZipArchive::new(file).map_err(zip)?;
		let mut entry = archive.by_name(name).map_err(zip)?;
		read(&mut entry).map_err(|source| io(&self.path.join(name), source))
	}
}

/// Decodes every access unit and compares each picture, in output order, with the next one the
/// reference holds, and its id with the next one `order` lists.
fn compare(
	stream: &[u8],
	units: &AccessUnits,
	order: &[usize],
	decoder: &mut dyn Decoder,
	reference: &mut impl Read,
) -> Result<usize> {
	let mut pictures = 0;
	let mut expected = Vec::new();
	let mut next = |decoder: &mut dyn Decoder, pictures: &mut usize| -> Result<bool> {
		let Some(picture) = decoder.receive()? else {
			return Ok(false);
		};
		// The samples alone pass a decoder that tags every picture alike, or swaps two pictures'
		// ids, on a stream whose pictures share a size.
		if let Some(&want) = order.get(*pictures)
			&& usize::try_from(picture.id) != Ok(want)
		{
			return Err(Error::Mismatch {
				picture: *pictures,
				detail: format!("output id {}, where FFmpeg outputs access unit {want}", picture.id),
			});
		}
		// The reference holds no sizes, so check each picture's against its access unit's SPS,
		// which the reference's layout then confirms.
		let unit = usize::try_from(picture.id).ok().and_then(|id| units.0.get(id));
		let want = unit.and_then(|unit| unit.size);
		if want != Some((picture.width, picture.height)) {
			return Err(Error::Mismatch {
				picture: *pictures,
				detail: format!(
					"output {}x{} for access unit {}, whose SPS crops to {want:?}",
					picture.width, picture.height, picture.id
				),
			});
		}
		expected.resize(picture.i420_len(), 0);
		let read = read_full(reference, &mut expected).map_err(|source| io(Path::new("reference"), source))?;
		if read < expected.len() {
			// Past the last access unit the decoder output too many; before it, the reference
			// holds too few.
			return Err(if *pictures >= units.0.len() {
				Error::Count {
					decoded: *pictures + 1,
					expected: units.0.len(),
				}
			} else {
				Error::Mismatch {
					picture: *pictures,
					detail: "the reference output ends before it".into(),
				}
			});
		}

		let mut at = 0;
		for index in 0..3 {
			let (width, _) = picture.size(index);
			for (y, row) in picture.rows(index).enumerate() {
				let want = &expected[at..at + width];
				if let Some(x) = row.iter().zip(want).position(|(got, want)| got != want) {
					return Err(Error::Mismatch {
						picture: *pictures,
						detail: format!(
							"plane {index} of {}x{} first differs at ({x}, {y}): {} where the reference has {}",
							picture.width, picture.height, row[x], want[x]
						),
					});
				}
				at += width;
			}
		}
		*pictures += 1;
		Ok(true)
	};

	for (id, au) in units.iter(stream).enumerate() {
		decoder.send(au, id as u64)?;
		while next(decoder, &mut pictures)? {}
	}
	decoder.flush()?;
	while next(decoder, &mut pictures)? {}

	// Every access unit codes one picture, since the streams hold frames only.
	if pictures != units.0.len() {
		return Err(Error::Count {
			decoded: pictures,
			expected: units.0.len(),
		});
	}
	let mut rest = Vec::new();
	reference
		.read_to_end(&mut rest)
		.map_err(|source| io(Path::new("reference"), source))?;
	if !rest.is_empty() {
		return Err(Error::Mismatch {
			picture: pictures,
			detail: format!(
				"the reference output holds {} bytes past the last access unit's picture",
				rest.len()
			),
		});
	}
	Ok(pictures)
}

fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
	let mut filled = 0;
	while filled < buf.len() {
		match reader.read(&mut buf[filled..])? {
			0 => break,
			n => filled += n,
		}
	}
	Ok(filled)
}

fn io(path: &Path, source: std::io::Error) -> Error {
	Error::Io {
		path: path.to_path_buf(),
		source,
	}
}
