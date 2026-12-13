//! Every encoder on every raw source, its stream checked bit for bit in all three decoders:
//! x264's and kodecs-h264's against their own reconstruction, and
//! OpenH264's, which exposes none, against FFmpeg's pictures. The reference encoders prove the
//! check on encoders known to be right.

use std::sync::OnceLock;

use kodecs_h264::{NaluType, Parser, SliceType, Unit};
use kodecs_h264_harness::encode::{self, Encoded, Rate, Settings};
use kodecs_h264_harness::kodecs::{self, Kodecs};
use kodecs_h264_harness::source::{self, Source};
use kodecs_h264_harness::{Decoder, Encoder, Result, in_scope, metrics};
use kodecs_h264_reference::lineup::QPS;
use kodecs_h264_reference::x264::{self, Preset};
use kodecs_h264_reference::{ffmpeg::Ffmpeg, openh264, openh264::OpenH264};

/// Every source, read once for every test.
fn sources() -> &'static [Source] {
	static SOURCES: OnceLock<Vec<Source>> = OnceLock::new();
	SOURCES.get_or_init(|| {
		let names = source::sources();
		assert!(!names.is_empty(), "inputs.txt lists no sources");
		names
			.iter()
			.map(|name| Source::open(name).unwrap_or_else(|err| panic!("{name}: {err}")))
			.collect()
	})
}

fn settings(source: &Source, threads: usize) -> Settings {
	let frame = &source.frames[0];
	Settings {
		width: frame.width,
		height: frame.height,
		fps: source.fps,
		// A mid-range live bitrate: 2.5 Mbit/s at 720p, 5.6 at 1080p.
		rate: Rate::Bitrate((frame.width * frame.height * 27 / 10) as u32),
		intra: false,
		threads,
	}
}

/// `source`'s settings with every picture intra at `qp`, on one thread.
fn intra(source: &Source, qp: u8) -> Settings {
	Settings {
		rate: Rate::Qp(qp),
		intra: true,
		..settings(source, 1)
	}
}

/// `source`'s settings with P pictures at `qp`, on one thread.
fn live_qp(source: &Source, qp: u8) -> Settings {
	Settings {
		rate: Rate::Qp(qp),
		..settings(source, 1)
	}
}

/// Encodes `source` with `encoder`, then [`check`]s the stream and that every slice of it is an
/// I slice at `qp`.
fn check_intra_stream(source: &Source, encoder: &mut dyn Encoder, qp: u8) {
	let encoded = encode::encode(encoder, source.frames.iter().map(|f| (f, false))).unwrap();
	check_intra(&encoded.stream, qp);
	check_encoded(source, &encoded).unwrap();
}

/// Fails unless every slice of `stream` is an I slice at `qp`.
fn check_intra(stream: &[u8], qp: u8) {
	let mut parser = Parser::new(stream.len());
	let mut rest = stream;
	let mut slices = 0;
	while let Some(unit) = parser.next(&mut rest).unwrap() {
		if let Unit::Slice { header, .. } = unit {
			assert_eq!(header.slice_type, SliceType::I);
			assert_eq!(header.slice_qp, i32::from(qp));
			slices += 1;
		}
	}
	assert!(slices > 0);
}

/// Encodes `source` and checks the stream in all three decoders.
fn check(source: &Source, mut encoder: impl Encoder) -> Result<()> {
	check_encoded(
		source,
		&encode::encode(&mut encoder, source.frames.iter().map(|f| (f, false)))?,
	)
}

/// Compares each decoder's pictures with the encoder's reconstruction or FFmpeg's pictures.
fn check_encoded(source: &Source, encoded: &Encoded) -> Result<()> {
	assert!(in_scope(&encoded.stream), "{}: outside decoder scope", source.name);
	let want = match &encoded.reconstruction {
		Some(frames) => frames.clone(),
		None => encode::decode(encoded, &mut Ffmpeg::strict()?)?,
	};
	// A stream the decoders agree on could still be garbage, such as one whose planes the
	// encoder read wrong; a sound encode at these rates is well above this.
	let quality = metrics::quality(&source.frames, &want);
	assert!(quality.psnr > 30.0, "{}: PSNR {:.2} dB", source.name, quality.psnr);

	let decoders: [(&str, Box<dyn Decoder>); 3] = [
		("FFmpeg", Box::new(Ffmpeg::strict()?)),
		("OpenH264", Box::new(OpenH264::new()?)),
		("kodecs-h264", Box::new(Kodecs::new())),
	];
	for (name, mut decoder) in decoders {
		compare(encoded, &want, decoder.as_mut())
			.map_err(|err| kodecs_h264_harness::Error::Decoder(format!("{}: {name}: {err}", source.name).into()))?;
	}
	Ok(())
}

fn compare(encoded: &Encoded, want: &[source::Frame], decoder: &mut dyn Decoder) -> Result<()> {
	encode::compare(want, &encode::decode(encoded, decoder)?)
}

/// x264 at each preset, Constrained Baseline, which kodecs-h264's decoder checks too.
#[test]
fn x264_baseline() {
	for source in sources() {
		for preset in [Preset::Ultrafast, Preset::Veryfast, Preset::Medium] {
			let config = x264::Config {
				preset,
				sliced: false,
				baseline: true,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 1), config).unwrap();
			check(source, encoder).unwrap();
		}
	}
}

/// x264 at each preset, with the High profile tools the preset enables.
#[test]
fn x264_high() {
	for source in sources() {
		for preset in [Preset::Ultrafast, Preset::Veryfast, Preset::Medium] {
			let config = x264::Config {
				preset,
				sliced: false,
				baseline: false,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 1), config).unwrap();
			check(source, encoder).unwrap();
		}
	}
}

/// x264's threads, sliced (a slice each) and by frame (output held back a frame each), which
/// `encode::encode` must still collect in order.
#[test]
fn x264_threads() {
	for source in sources() {
		for sliced in [false, true] {
			let config = x264::Config {
				preset: Preset::Veryfast,
				sliced,
				baseline: true,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 4), config).unwrap();
			check(source, encoder).unwrap();
		}
	}
}

/// OpenH264 on one thread and on four, which codes four slices.
#[test]
fn openh264() {
	for source in sources() {
		for threads in [1, 4] {
			let encoder = openh264::Encoder::new(&settings(source, threads)).unwrap();
			check(source, encoder).unwrap();
		}
	}
}

/// x264 at `medium`, Constrained Baseline, and OpenH264, each with every picture intra at a fixed
/// QP: the settings `just compression` compares kodecs-h264 at.
#[test]
fn reference_intra() {
	for source in sources() {
		let qp = QPS[1];
		let config = x264::Config {
			preset: Preset::Medium,
			sliced: false,
			baseline: true,
			reconstruct: true,
		};
		let encoders: [Box<dyn Encoder>; 2] = [
			Box::new(x264::Encoder::new(&intra(source, qp), config).unwrap()),
			Box::new(openh264::Encoder::new(&intra(source, qp)).unwrap()),
		];
		for mut encoder in encoders {
			check_intra_stream(source, encoder.as_mut(), qp);
		}
	}
}

/// kodecs-h264's encoder at the ends of the QP curves, with P pictures and every picture intra,
/// and at QP 0, its highest rate, on a few frames.
#[test]
fn kodecs() {
	for source in sources() {
		for qp in [QPS[0], QPS[3]] {
			check_intra_stream(source, &mut kodecs::Encoder::new(&intra(source, qp)).unwrap(), qp);
			let mut encoder = kodecs::Encoder::new(&live_qp(source, qp)).unwrap();
			let encoded = check_keys(&source.frames, &mut encoder, qp);
			check_encoded(source, &encoded).unwrap();
		}
		let few = Source {
			frames: source.frames[..3].to_vec(),
			..source.clone()
		};
		check(&few, kodecs::Encoder::new(&intra(source, 0)).unwrap()).unwrap();
		check(&few, kodecs::Encoder::new(&live_qp(source, 0)).unwrap()).unwrap();
	}
}

/// The reference adapters must honor the same requests on the fixed-QP path.
#[test]
fn reference_keys() {
	let source = &sources()[0];
	let qp = QPS[1];
	let settings = live_qp(source, qp);
	let config = x264::Config {
		preset: Preset::Medium,
		sliced: false,
		baseline: true,
		reconstruct: true,
	};
	let mut x264 = x264::Encoder::new(&settings, config).unwrap();
	let mut openh264 = openh264::Encoder::new(&settings).unwrap();
	for encoder in [&mut x264 as &mut dyn Encoder, &mut openh264] {
		check_keys(&source.frames[..5], encoder, qp);
	}
}

/// Keep the key requests independent of the encoder's all-intra setting.
fn check_keys(frames: &[source::Frame], encoder: &mut dyn Encoder, qp: u8) -> Encoded {
	let requested = |i| matches!(i, 2 | 3);
	let encoded = encode::encode(encoder, frames.iter().enumerate().map(|(i, f)| (f, requested(i)))).unwrap();
	let mut parser = Parser::new(encoded.stream.len());
	for index in 0..encoded.units.len() {
		let key = index == 0 || requested(index);
		let mut unit = encoded.unit(index);
		let mut slices = 0;
		while let Some(nal) = parser.next(&mut unit).unwrap() {
			if let Unit::Slice { nal, header, .. } = nal {
				assert_eq!(nal.type_ == NaluType::SliceIdr, key, "frame {index}");
				assert_eq!(header.slice_type, if key { SliceType::I } else { SliceType::P });
				assert_eq!(header.slice_qp, i32::from(qp));
				slices += 1;
			}
		}
		assert_eq!(slices, 1);
	}
	encoded
}

/// kodecs-h264's bitrate modes on the camera and screen sources at the live bitrate
/// [`settings`] picks, with a key frame requested halfway: each stream, its slices' QPs varying,
/// decodes in all three decoders to the reconstruction. Prints each mode's achieved bitrate
/// against its target, and its PSNR, with `--nocapture`, for a reader to judge, since no
/// threshold fits every source.
#[test]
fn kodecs_rate() {
	use std::num::NonZeroU32;

	use kodecs_h264::PlaneRef;
	use kodecs_h264::encode::{Config, Rate as KodecsRate};

	for source in sources() {
		if !(source.name.starts_with("camera") || source.name.starts_with("screen")) {
			continue;
		}
		let Rate::Bitrate(target) = settings(source, 1).rate else {
			unreachable!("live settings hold a bitrate");
		};
		let bitrate = NonZeroU32::new(target).unwrap();
		let (width, height) = (source.frames[0].width, source.frames[0].height);
		for (mode, rate) in [
			("variable", KodecsRate::Variable { bitrate }),
			("constant", KodecsRate::Constant { bitrate }),
		] {
			let mut config = Config::new(width as u32, height as u32, source.fps);
			config.rate = rate;
			let mut encoder = kodecs_h264::Encoder::new(config).unwrap();
			let mut encoded = Encoded {
				reconstruction: Some(Vec::with_capacity(source.frames.len())),
				..Default::default()
			};
			for (n, frame) in source.frames.iter().enumerate() {
				let picture = frame.picture(n as u64);
				let planes = std::array::from_fn(|index| {
					let (width, height) = picture.size(index);
					PlaneRef {
						data: picture.planes[index].data,
						stride: picture.planes[index].stride,
						width,
						height,
					}
				});
				let start = encoded.stream.len();
				encoder
					.encode(planes, n == source.frames.len() / 2, &mut encoded.stream)
					.unwrap();
				encoded.units.push(start..encoded.stream.len());
				let recon = encoder.reconstruction();
				let mut data = Vec::with_capacity(frame.data.len());
				for index in 0..3 {
					let plane = recon.plane(index);
					for row in 0..plane.height {
						data.extend_from_slice(&plane.data[row * plane.stride..][..plane.width]);
					}
				}
				encoded
					.reconstruction
					.as_mut()
					.unwrap()
					.push(source::Frame { width, height, data });
			}
			check_encoded(source, &encoded).unwrap();
			let (fps_num, fps_den) = source.fps;
			let seconds = source.frames.len() as f64 * f64::from(fps_den) / f64::from(fps_num);
			let achieved = 8.0 * encoded.stream.len() as f64 / seconds;
			let quality = metrics::quality(&source.frames, encoded.reconstruction.as_ref().unwrap());
			eprintln!(
				"{} {mode}: {:.0} kbit/s of {:.0} ({:.2}x), PSNR {:.2} dB",
				source.name,
				achieved / 1000.0,
				f64::from(target) / 1000.0,
				achieved / f64::from(target),
				quality.psnr,
			);
		}
	}
}
