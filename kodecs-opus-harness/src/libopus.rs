//! C libopus, loaded at runtime.
//!
//! The build script compiles each release into a shared library without SIMD or runtime CPU
//! detection, matching kodecs-opus's scalar port, and again with them, as it ships, for the
//! benchmarks. Loading at runtime, each into its own namespace, lets every build run beside the
//! others in one process.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;

use crate::{Application, Decode, DecoderConfig, Encode, EncoderConfig, Error, Mapping, Signal, Version};

const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_APPLICATION_AUDIO: c_int = 2049;
const OPUS_AUTO: c_int = -1000;
const OPUS_SIGNAL_VOICE: c_int = 3001;
const OPUS_SIGNAL_MUSIC: c_int = 3002;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
const OPUS_GET_BITRATE_REQUEST: c_int = 4003;
const OPUS_SET_DTX_REQUEST: c_int = 4016;
const OPUS_SET_FORCE_CHANNELS_REQUEST: c_int = 4022;
const OPUS_SET_SIGNAL_REQUEST: c_int = 4024;
const OPUS_GET_LOOKAHEAD_REQUEST: c_int = 4027;
const OPUS_RESET_STATE: c_int = 4028;
const OPUS_GET_FINAL_RANGE_REQUEST: c_int = 4031;
const OPUS_SET_GAIN_REQUEST: c_int = 4034;
const OPUS_GET_IN_DTX_REQUEST: c_int = 4049;

type Create = unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut c_void;
type Ctl = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void);
type EncodeFloat = unsafe extern "C" fn(*mut c_void, *const f32, c_int, *mut u8, i32) -> i32;
type EncodeI16 = unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut u8, i32) -> i32;

/// How the build script compiled a release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Build {
	/// Without SIMD or floating-point contraction, for bit-exact comparison.
	Scalar,
	/// As `./configure` builds it by default, with SIMD and runtime CPU detection.
	#[cfg(libopus_simd)]
	Simd,
}

/// One C libopus build's entry points.
pub struct Library {
	/// Kept loaded, in a static, for as long as the functions below are called.
	_library: libloading::Library,
	decoder_create: unsafe extern "C" fn(i32, c_int, c_int, c_int, *const u8, *mut c_int) -> *mut c_void,
	decode_float: unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut f32, c_int, c_int) -> c_int,
	decode_i16: unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int,
	decoder_ctl: Ctl,
	decoder_destroy: Destroy,
	encoder_create: Create,
	encode_float: EncodeFloat,
	encode_i16: EncodeI16,
	encoder_ctl: Ctl,
	encoder_destroy: Destroy,
	surround_create:
		unsafe extern "C" fn(i32, c_int, c_int, *mut c_int, *mut c_int, *mut u8, c_int, *mut c_int) -> *mut c_void,
	surround_encode_float: EncodeFloat,
	surround_encode_i16: EncodeI16,
	surround_ctl: Ctl,
	surround_destroy: Destroy,
}

impl Library {
	/// Release `version` as `build`, loaded on first use.
	///
	/// # Panics
	///
	/// When the library the build script made is gone, or reports another release.
	pub fn load(version: Version, build: Build) -> &'static Self {
		static V1_6_1: OnceLock<Library> = OnceLock::new();
		#[cfg(libopus_simd)]
		static V1_6_1_SIMD: OnceLock<Library> = OnceLock::new();
		let (cell, path) = match (version, build) {
			(Version::V1_6_1, Build::Scalar) => (&V1_6_1, env!("LIBOPUS_1_6_1")),
			#[cfg(libopus_simd)]
			(Version::V1_6_1, Build::Simd) => (&V1_6_1_SIMD, env!("LIBOPUS_1_6_1_SIMD")),
		};
		cell.get_or_init(|| {
			// SAFETY: libopus's initializers only set up its own static tables.
			let library =
				unsafe { libloading::Library::new(path) }.unwrap_or_else(|err| panic!("loading {path}: {err}"));
			// SAFETY: opus_get_version_string takes nothing and returns a static C string.
			let reported = unsafe {
				let get: unsafe extern "C" fn() -> *const c_char = symbol(&library, "opus_get_version_string");
				CStr::from_ptr(get()).to_string_lossy().into_owned()
			};
			assert_eq!(reported, format!("libopus {version}"), "{path} is another release");
			Self::bind(library)
		})
	}

	/// The entry points of `library`, which the result keeps loaded.
	fn bind(library: libloading::Library) -> Self {
		// SAFETY: each type matches the prototype in libopus's public headers, and the library
		// moves into the result, which lives in a static and is never dropped.
		unsafe {
			Self {
				decoder_create: symbol(&library, "opus_multistream_decoder_create"),
				decode_float: symbol(&library, "opus_multistream_decode_float"),
				decode_i16: symbol(&library, "opus_multistream_decode"),
				decoder_ctl: symbol(&library, "opus_multistream_decoder_ctl"),
				decoder_destroy: symbol(&library, "opus_multistream_decoder_destroy"),
				encoder_create: symbol(&library, "opus_encoder_create"),
				encode_float: symbol(&library, "opus_encode_float"),
				encode_i16: symbol(&library, "opus_encode"),
				encoder_ctl: symbol(&library, "opus_encoder_ctl"),
				encoder_destroy: symbol(&library, "opus_encoder_destroy"),
				surround_create: symbol(&library, "opus_multistream_surround_encoder_create"),
				surround_encode_float: symbol(&library, "opus_multistream_encode_float"),
				surround_encode_i16: symbol(&library, "opus_multistream_encode"),
				surround_ctl: symbol(&library, "opus_multistream_encoder_ctl"),
				surround_destroy: symbol(&library, "opus_multistream_encoder_destroy"),
				_library: library,
			}
		}
	}

	/// A multistream decoder, which decodes family 0 too, as moq-audio's does.
	pub fn decoder(&'static self, config: &DecoderConfig) -> Result<Decoder, Error> {
		let rate = i32::try_from(config.sample_rate).map_err(|_| Error::BadArg)?;
		let channels = c_int::try_from(config.mapping.table.len()).map_err(|_| Error::BadArg)?;
		let mut err = 0;
		// SAFETY: libopus reads `channels` entries of the table, all of it.
		let inner = unsafe {
			(self.decoder_create)(
				rate,
				channels,
				config.mapping.streams.into(),
				config.mapping.coupled.into(),
				config.mapping.table.as_ptr(),
				&mut err,
			)
		};
		check(err)?;
		assert!(!inner.is_null(), "libopus returned no decoder and no error");
		// Owned from here, so an error below frees it.
		let mut decoder = Decoder {
			library: self,
			inner,
			channels: config.mapping.table.len(),
		};
		decoder.set_gain(config.gain)?;
		Ok(decoder)
	}

	/// An encoder: a single stream for one or two channels, or a family 1 surround
	/// multistream encoder for more.
	pub fn encoder(&'static self, config: &EncoderConfig) -> Result<Encoder, Error> {
		let rate = i32::try_from(config.sample_rate).map_err(|_| Error::BadArg)?;
		let application = match config.application {
			Application::Voip => OPUS_APPLICATION_VOIP,
			Application::Audio => OPUS_APPLICATION_AUDIO,
			_ => return Err(Error::Unimplemented),
		};
		let mut err = 0;
		let (inner, surround) = if config.channels <= 2 {
			// SAFETY: `err` is a valid out-pointer; libopus checks every other argument.
			let inner = unsafe { (self.encoder_create)(rate, config.channels.into(), application, &mut err) };
			(inner, None)
		} else {
			let (mut streams, mut coupled) = (0, 0);
			let mut table = vec![0u8; config.channels.into()];
			// SAFETY: libopus writes one table entry per channel, and the counts and `err`
			// are valid out-pointers.
			let inner = unsafe {
				(self.surround_create)(
					rate,
					config.channels.into(),
					1,
					&mut streams,
					&mut coupled,
					table.as_mut_ptr(),
					application,
					&mut err,
				)
			};
			let mapping = Mapping {
				streams: u8::try_from(streams).map_err(|_| Error::Internal)?,
				coupled: u8::try_from(coupled).map_err(|_| Error::Internal)?,
				table,
			};
			(inner, Some(mapping))
		};
		check(err)?;
		assert!(!inner.is_null(), "libopus returned no encoder and no error");
		let mut encoder = Encoder {
			library: self,
			inner,
			channels: config.channels.into(),
			surround,
		};
		let bitrate = i32::try_from(config.bitrate).map_err(|_| Error::BadArg)?;
		encoder.ctl(OPUS_SET_BITRATE_REQUEST, bitrate)?;
		encoder.set_signal(config.signal)?;
		encoder.set_dtx(config.dtx)?;
		Ok(encoder)
	}
}

/// Look up `name` in `library` as a function of type `T`.
///
/// # Safety
///
/// `T` must be the function pointer type of `name`'s C prototype, and `library` must stay
/// loaded for as long as the result is called.
unsafe fn symbol<T: Copy>(library: &libloading::Library, name: &str) -> T {
	// SAFETY: the caller guarantees the type and the library's lifetime.
	*unsafe { library.get::<T>(name.as_bytes()) }.unwrap_or_else(|err| panic!("libopus lacks {name}: {err}"))
}

/// A libopus return value, or the error its negative code names.
fn check(code: c_int) -> Result<c_int, Error> {
	match code {
		0.. => Ok(code),
		-1 => Err(Error::BadArg),
		-2 => Err(Error::BufferTooSmall),
		-4 => Err(Error::InvalidPacket),
		-5 => Err(Error::Unimplemented),
		-6 => Err(Error::InvalidState),
		-7 => Err(Error::AllocFail),
		_ => Err(Error::Internal),
	}
}

/// A C libopus multistream decoder.
pub struct Decoder {
	library: &'static Library,
	inner: *mut c_void,
	channels: usize,
}

impl Decode for Decoder {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		let len = i32::try_from(packet.len()).map_err(|_| Error::BadArg)?;
		let frame_size = c_int::try_from(pcm.len() / self.channels).map_err(|_| Error::BadArg)?;
		// A lost packet is a zero length, which libopus conceals without reading `packet`, as
		// kodecs-opus's wrapper passes it.
		// SAFETY: `inner` is live, libopus reads `len` bytes of `packet` and writes at most
		// `frame_size * channels` samples, within `pcm`.
		let samples =
			unsafe { (self.library.decode_float)(self.inner, packet.as_ptr(), len, pcm.as_mut_ptr(), frame_size, 0) };
		Ok(check(samples)? as usize)
	}

	fn decode_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		let len = i32::try_from(packet.len()).map_err(|_| Error::BadArg)?;
		let frame_size = c_int::try_from(pcm.len() / self.channels).map_err(|_| Error::BadArg)?;
		// SAFETY: as for `decode`, with 16-bit samples.
		let samples =
			unsafe { (self.library.decode_i16)(self.inner, packet.as_ptr(), len, pcm.as_mut_ptr(), frame_size, 0) };
		Ok(check(samples)? as usize)
	}

	fn reset(&mut self) -> Result<(), Error> {
		// SAFETY: `inner` is live and OPUS_RESET_STATE takes no arguments.
		check(unsafe { (self.library.decoder_ctl)(self.inner, OPUS_RESET_STATE) })?;
		Ok(())
	}

	fn set_gain(&mut self, gain: i16) -> Result<(), Error> {
		// SAFETY: `inner` is live and OPUS_SET_GAIN takes one int.
		check(unsafe { (self.library.decoder_ctl)(self.inner, OPUS_SET_GAIN_REQUEST, c_int::from(gain)) })?;
		Ok(())
	}

	fn final_range(&self) -> Result<u32, Error> {
		let mut range = 0u32;
		// SAFETY: `inner` is live and OPUS_GET_FINAL_RANGE writes one `opus_uint32` through the
		// pointer, to `range`.
		check(unsafe { (self.library.decoder_ctl)(self.inner, OPUS_GET_FINAL_RANGE_REQUEST, &raw mut range) })?;
		Ok(range)
	}
}

impl Drop for Decoder {
	fn drop(&mut self) {
		// SAFETY: `inner` is live and owned by this handle alone.
		unsafe { (self.library.decoder_destroy)(self.inner) };
	}
}

/// A C libopus encoder, single stream or surround.
pub struct Encoder {
	library: &'static Library,
	inner: *mut c_void,
	channels: usize,
	surround: Option<Mapping>,
}

impl Encoder {
	/// The mapping a surround encoder's packets decode with, or `None` for a single stream.
	pub fn surround(&self) -> Option<&Mapping> {
		self.surround.as_ref()
	}

	/// Let the encoder choose its coded channel count again (`OPUS_SET_FORCE_CHANNELS(OPUS_AUTO)`).
	pub fn unforce_channels(&mut self) -> Result<(), Error> {
		self.ctl(OPUS_SET_FORCE_CHANNELS_REQUEST, OPUS_AUTO)
	}

	/// The ctl entry point for this kind of encoder.
	fn ctl_fn(&self) -> Ctl {
		match self.surround {
			None => self.library.encoder_ctl,
			Some(_) => self.library.surround_ctl,
		}
	}

	fn ctl(&mut self, request: c_int, value: c_int) -> Result<(), Error> {
		// SAFETY: `inner` is live and each setter request takes one int.
		check(unsafe { self.ctl_fn()(self.inner, request, value) })?;
		Ok(())
	}

	/// Read an int getter `request`.
	fn get(&self, request: c_int) -> Result<c_int, Error> {
		let mut value: c_int = 0;
		// SAFETY: `inner` is live and each getter request writes one int through the pointer.
		check(unsafe { self.ctl_fn()(self.inner, request, &raw mut value) })?;
		Ok(value)
	}
}

impl Encode for Encoder {
	fn encode(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error> {
		if !pcm.len().is_multiple_of(self.channels) {
			return Err(Error::BadArg);
		}
		let frame_size = c_int::try_from(pcm.len() / self.channels).map_err(|_| Error::BadArg)?;
		let max = i32::try_from(packet.len()).unwrap_or(i32::MAX);
		let encode = match self.surround {
			None => self.library.encode_float,
			Some(_) => self.library.surround_encode_float,
		};
		// SAFETY: `inner` is live, libopus reads `frame_size * channels` samples (all of
		// `pcm`) and writes at most `max` bytes of `packet`.
		let len = unsafe { encode(self.inner, pcm.as_ptr(), frame_size, packet.as_mut_ptr(), max) };
		Ok(check(len)? as usize)
	}

	fn encode_i16(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error> {
		if !pcm.len().is_multiple_of(self.channels) {
			return Err(Error::BadArg);
		}
		let frame_size = c_int::try_from(pcm.len() / self.channels).map_err(|_| Error::BadArg)?;
		let max = i32::try_from(packet.len()).unwrap_or(i32::MAX);
		let encode = match self.surround {
			None => self.library.encode_i16,
			Some(_) => self.library.surround_encode_i16,
		};
		// SAFETY: as for `encode`, with 16-bit samples.
		let len = unsafe { encode(self.inner, pcm.as_ptr(), frame_size, packet.as_mut_ptr(), max) };
		Ok(check(len)? as usize)
	}

	fn reset(&mut self) -> Result<(), Error> {
		// SAFETY: `inner` is live and OPUS_RESET_STATE takes no arguments.
		check(unsafe { self.ctl_fn()(self.inner, OPUS_RESET_STATE) })?;
		Ok(())
	}

	fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
		self.ctl(
			OPUS_SET_BITRATE_REQUEST,
			i32::try_from(bitrate).map_err(|_| Error::BadArg)?,
		)
	}

	fn set_signal(&mut self, signal: Signal) -> Result<(), Error> {
		let signal = match signal {
			Signal::Auto => OPUS_AUTO,
			Signal::Voice => OPUS_SIGNAL_VOICE,
			Signal::Music => OPUS_SIGNAL_MUSIC,
			_ => return Err(Error::Unimplemented),
		};
		self.ctl(OPUS_SET_SIGNAL_REQUEST, signal)
	}

	fn set_dtx(&mut self, dtx: bool) -> Result<(), Error> {
		self.ctl(OPUS_SET_DTX_REQUEST, dtx.into())
	}

	fn bitrate(&self) -> Result<u32, Error> {
		u32::try_from(self.get(OPUS_GET_BITRATE_REQUEST)?).map_err(|_| Error::Internal)
	}

	fn in_dtx(&self) -> Result<bool, Error> {
		Ok(self.get(OPUS_GET_IN_DTX_REQUEST)? != 0)
	}

	fn lookahead(&self) -> Result<usize, Error> {
		usize::try_from(self.get(OPUS_GET_LOOKAHEAD_REQUEST)?).map_err(|_| Error::Internal)
	}

	fn final_range(&self) -> Result<u32, Error> {
		let mut range = 0u32;
		// SAFETY: `inner` is live and OPUS_GET_FINAL_RANGE writes one `opus_uint32` through the
		// pointer, to `range`.
		check(unsafe { self.ctl_fn()(self.inner, OPUS_GET_FINAL_RANGE_REQUEST, &raw mut range) })?;
		Ok(range)
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		let destroy = match self.surround {
			None => self.library.encoder_destroy,
			Some(_) => self.library.surround_destroy,
		};
		// SAFETY: `inner` is live and owned by this handle alone.
		unsafe { destroy(self.inner) };
	}
}

#[cfg(test)]
mod packet_tests;
