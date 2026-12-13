//! PCM streams, parameter negotiation and timestamped status.
use crate::alsa;
pub(crate) mod timestamp;
pub use timestamp::Timestamp;

use libc::{c_int, c_short, c_uint, c_ushort, pollfd};

use core::ffi::CStr;

use super::error::*;
use super::{Direction, ValueOr, poll};
use core::ptr;
/// [snd_pcm_sframes_t](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html)
pub type Frames = alsa::snd_pcm_sframes_t;
/// An unsigned frame count for buffer sizes and thresholds.
pub type UFrames = alsa::snd_pcm_uframes_t;

/// [snd_pcm_info_t](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) wrapper - PCM generic info container
#[derive(Debug)]
pub struct Info(pub(crate) *mut alsa::snd_pcm_info_t);

impl Info {
	pub(crate) fn new() -> Result<Info> {
		let mut p = ptr::null_mut();
		acheck!(snd_pcm_info_malloc(&mut p)).map(|_| Info(p))
	}

	pub fn get_card(&self) -> i32 {
		unsafe { crate::loaded().snd_pcm_info_get_card(self.0) }
	}

	pub fn get_device(&self) -> u32 {
		unsafe { crate::loaded().snd_pcm_info_get_device(self.0) }
	}

	pub fn get_subdevice(&self) -> u32 {
		unsafe { crate::loaded().snd_pcm_info_get_subdevice(self.0) }
	}

	pub fn get_id(&self) -> Result<&str> {
		let c = unsafe { crate::loaded().snd_pcm_info_get_id(self.0) };
		unsafe { from_const("snd_pcm_info_get_id", c) }
	}

	pub fn get_name(&self) -> Result<&str> {
		let c = unsafe { crate::loaded().snd_pcm_info_get_name(self.0) };
		unsafe { from_const("snd_pcm_info_get_name", c) }
	}

	pub fn get_subdevice_name(&self) -> Result<&str> {
		let c = unsafe { crate::loaded().snd_pcm_info_get_subdevice_name(self.0) };
		unsafe { from_const("snd_pcm_info_get_subdevice_name", c) }
	}

	/// Read the stream direction; an unknown value fails with `ENOTSUP`.
	pub fn get_stream(&self) -> Result<Direction> {
		direction_from_c(unsafe { crate::loaded().snd_pcm_info_get_stream(self.0) })
	}

	pub fn get_subdevices_count(&self) -> u32 {
		unsafe { crate::loaded().snd_pcm_info_get_subdevices_count(self.0) }
	}

	pub fn get_subdevices_avail(&self) -> u32 {
		unsafe { crate::loaded().snd_pcm_info_get_subdevices_avail(self.0) }
	}

	pub(crate) fn set_device(&mut self, device: u32) {
		unsafe { crate::loaded().snd_pcm_info_set_device(self.0, device) }
	}

	pub(crate) fn set_stream(&mut self, direction: Direction) {
		let stream = match direction {
			Direction::Capture => alsa::SND_PCM_STREAM_CAPTURE,
			Direction::Playback => alsa::SND_PCM_STREAM_PLAYBACK,
		};
		unsafe { crate::loaded().snd_pcm_info_set_stream(self.0, stream) }
	}

	pub(crate) fn set_subdevice(&mut self, subdevice: u32) {
		unsafe { crate::loaded().snd_pcm_info_set_subdevice(self.0, subdevice) }
	}
}

fn direction_from_c(stream: alsa::snd_pcm_stream_t) -> Result<Direction> {
	match stream {
		alsa::SND_PCM_STREAM_CAPTURE => Ok(Direction::Capture),
		alsa::SND_PCM_STREAM_PLAYBACK => Ok(Direction::Playback),
		_ => Err(Error::unsupported("snd_pcm_info_get_stream")),
	}
}

impl Drop for Info {
	fn drop(&mut self) {
		unsafe { crate::loaded().snd_pcm_info_free(self.0) };
	}
}

/// [snd_pcm_t](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) wrapper - start here for audio playback and recording
#[derive(Debug)]
pub struct PCM(*mut alsa::snd_pcm_t, Direction);

// An owned handle can move between threads. Access through shared references stays on one thread.
unsafe impl Send for PCM {}

impl PCM {
	/// Open a playback or capture stream by its ALSA device name.
	pub fn open(name: &CStr, dir: Direction, nonblock: bool) -> Result<PCM> {
		let mut r = ptr::null_mut();
		let stream = match dir {
			Direction::Capture => alsa::SND_PCM_STREAM_CAPTURE,
			Direction::Playback => alsa::SND_PCM_STREAM_PLAYBACK,
		};
		let flags = if nonblock { alsa::SND_PCM_NONBLOCK as c_int } else { 0 };
		acheck!(snd_pcm_open(&mut r, name.as_ptr(), stream, flags)).map(|_| PCM(r, dir))
	}

	pub fn start(&self) -> Result<()> {
		acheck!(snd_pcm_start(self.0)).map(|_| ())
	}
	pub fn drop(&self) -> Result<()> {
		acheck!(snd_pcm_drop(self.0)).map(|_| ())
	}
	pub fn pause(&self, pause: bool) -> Result<()> {
		acheck!(snd_pcm_pause(self.0, if pause { 1 } else { 0 })).map(|_| ())
	}
	pub fn resume(&self) -> Result<()> {
		acheck!(snd_pcm_resume(self.0)).map(|_| ())
	}
	pub fn drain(&self) -> Result<()> {
		acheck!(snd_pcm_drain(self.0)).map(|_| ())
	}
	pub fn prepare(&self) -> Result<()> {
		acheck!(snd_pcm_prepare(self.0)).map(|_| ())
	}
	pub fn reset(&self) -> Result<()> {
		acheck!(snd_pcm_reset(self.0)).map(|_| ())
	}
	pub fn recover(&self, err: c_int, silent: bool) -> Result<()> {
		acheck!(snd_pcm_recover(self.0, err, if silent { 1 } else { 0 })).map(|_| ())
	}

	/// Wrapper around snd_pcm_recover.
	///
	/// Returns Ok if the error was successfully recovered from, or the original
	/// error if the error was unhandled.
	pub fn try_recover(&self, err: Error, silent: bool) -> Result<()> {
		match err {
			Error::Alsa(_, errno) if errno > 0 => self.recover(-errno, silent),
			err => Err(err),
		}
	}

	pub fn wait(&self, timeout_ms: Option<u32>) -> Result<bool> {
		let timeout = timeout_ms
			.map(c_int::try_from)
			.transpose()
			.map_err(|_| Error::invalid("PCM wait timeout"))?
			.unwrap_or(-1);
		acheck!(snd_pcm_wait(self.0, timeout)).map(|i| i == 1)
	}

	/// Read the stream state; an unknown value fails with `ENOTSUP`.
	pub fn state(&self) -> Result<State> {
		State::from_c_int(
			unsafe { crate::loaded().snd_pcm_state(self.0) } as c_int,
			"snd_pcm_state",
		)
	}

	pub fn avail_update(&self) -> Result<Frames> {
		acheck!(snd_pcm_avail_update(self.0))
	}
	pub fn avail(&self) -> Result<Frames> {
		acheck!(snd_pcm_avail(self.0))
	}

	pub fn avail_delay(&self) -> Result<(Frames, Frames)> {
		let (mut a, mut d) = (0, 0);
		acheck!(snd_pcm_avail_delay(self.0, &mut a, &mut d)).map(|_| (a, d))
	}
	pub fn delay(&self) -> Result<Frames> {
		let mut d = 0;
		acheck!(snd_pcm_delay(self.0, &mut d)).map(|_| d)
	}

	pub fn status(&self) -> Result<Status> {
		StatusBuilder::new().build(self)
	}
	/// Apply the negotiated hardware parameters.
	pub fn hw_params(&self, h: &HwParams) -> Result<()> {
		if !std::ptr::eq(self, h.1) {
			return Err(Error::invalid("hw_params"));
		}
		acheck!(snd_pcm_hw_params(self.0, h.0)).map(|_| ())
	}

	/// Retrieve current PCM hardware configuration.
	pub fn hw_params_current(&self) -> Result<HwParams<'_>> {
		HwParams::new(self).and_then(|h| acheck!(snd_pcm_hw_params_current(self.0, h.0)).map(|_| h))
	}

	pub fn sw_params(&self, h: &SwParams) -> Result<()> {
		if !std::ptr::eq(self, h.1) {
			return Err(Error::invalid("sw_params"));
		}
		acheck!(snd_pcm_sw_params(self.0, h.0)).map(|_| ())
	}

	pub fn sw_params_current(&self) -> Result<SwParams<'_>> {
		SwParams::new(self).and_then(|h| acheck!(snd_pcm_sw_params_current(self.0, h.0)).map(|_| h))
	}

	/// Wraps `snd_pcm_get_params`, returns `(buffer_size, period_size)`.
	pub fn get_params(&self) -> Result<(UFrames, UFrames)> {
		let mut buffer_size = 0;
		let mut period_size = 0;
		acheck!(snd_pcm_get_params(self.0, &mut buffer_size, &mut period_size)).map(|_| (buffer_size, period_size))
	}

	pub fn info(&self) -> Result<Info> {
		Info::new().and_then(|info| acheck!(snd_pcm_info(self.0, info.0)).map(|_| info))
	}
}
impl Drop for PCM {
	fn drop(&mut self) {
		unsafe { crate::loaded().snd_pcm_close(self.0) };
	}
}

/// Keep every `POLL*` bit ALSA reports, including ones `poll::Flags` has no name for.
fn revents_flags(revents: c_ushort) -> poll::Flags {
	poll::Flags::from_bits_retain(revents as c_short)
}

impl poll::Descriptors for PCM {
	fn count(&self) -> Result<usize> {
		acheck!(snd_pcm_poll_descriptors_count(self.0)).map(|n| n as usize)
	}
	fn fill(&self, p: &mut [pollfd]) -> Result<usize> {
		let z = unsafe {
			crate::loaded().snd_pcm_poll_descriptors(
				self.0,
				p.as_mut_ptr(),
				p.len().try_into().map_err(|_| Error::invalid("poll descriptors"))?,
			)
		};
		from_code("snd_pcm_poll_descriptors", z).map(|_| z as usize)
	}
	fn revents(&self, p: &mut [pollfd]) -> Result<poll::Flags> {
		let mut r = 0;
		let z = unsafe {
			crate::loaded().snd_pcm_poll_descriptors_revents(
				self.0,
				p.as_mut_ptr(),
				p.len().try_into().map_err(|_| Error::invalid("poll descriptors"))?,
				&mut r,
			)
		};
		from_code("snd_pcm_poll_descriptors_revents", z).map(|_| revents_flags(r))
	}
}
alsa_enum!(
	/// [SND_PCM_STATE_xxx](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) constants
	State, ALL_STATES[9],

	Open = SND_PCM_STATE_OPEN,
	Setup = SND_PCM_STATE_SETUP,
	Prepared = SND_PCM_STATE_PREPARED,
	Running = SND_PCM_STATE_RUNNING,
	XRun = SND_PCM_STATE_XRUN,
	Draining = SND_PCM_STATE_DRAINING,
	Paused = SND_PCM_STATE_PAUSED,
	Suspended = SND_PCM_STATE_SUSPENDED,
	Disconnected = SND_PCM_STATE_DISCONNECTED,
);

alsa_enum!(
	#[non_exhaustive]
	/// [SND_PCM_FORMAT_xxx](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) constants
	Format,
	ALL_FORMATS[52],
	Unknown = SND_PCM_FORMAT_UNKNOWN,
	S8 = SND_PCM_FORMAT_S8,
	U8 = SND_PCM_FORMAT_U8,
	S16LE = SND_PCM_FORMAT_S16_LE,
	S16BE = SND_PCM_FORMAT_S16_BE,
	U16LE = SND_PCM_FORMAT_U16_LE,
	U16BE = SND_PCM_FORMAT_U16_BE,
	S24LE = SND_PCM_FORMAT_S24_LE,
	S24BE = SND_PCM_FORMAT_S24_BE,
	U24LE = SND_PCM_FORMAT_U24_LE,
	U24BE = SND_PCM_FORMAT_U24_BE,
	S32LE = SND_PCM_FORMAT_S32_LE,
	S32BE = SND_PCM_FORMAT_S32_BE,
	U32LE = SND_PCM_FORMAT_U32_LE,
	U32BE = SND_PCM_FORMAT_U32_BE,
	FloatLE = SND_PCM_FORMAT_FLOAT_LE,
	FloatBE = SND_PCM_FORMAT_FLOAT_BE,
	Float64LE = SND_PCM_FORMAT_FLOAT64_LE,
	Float64BE = SND_PCM_FORMAT_FLOAT64_BE,
	IEC958SubframeLE = SND_PCM_FORMAT_IEC958_SUBFRAME_LE,
	IEC958SubframeBE = SND_PCM_FORMAT_IEC958_SUBFRAME_BE,
	MuLaw = SND_PCM_FORMAT_MU_LAW,
	ALaw = SND_PCM_FORMAT_A_LAW,
	ImaAdPCM = SND_PCM_FORMAT_IMA_ADPCM,
	MPEG = SND_PCM_FORMAT_MPEG,
	GSM = SND_PCM_FORMAT_GSM,
	S20LE = SND_PCM_FORMAT_S20_LE,
	S20BE = SND_PCM_FORMAT_S20_BE,
	U20LE = SND_PCM_FORMAT_U20_LE,
	U20BE = SND_PCM_FORMAT_U20_BE,
	Special = SND_PCM_FORMAT_SPECIAL,
	S243LE = SND_PCM_FORMAT_S24_3LE,
	S243BE = SND_PCM_FORMAT_S24_3BE,
	U243LE = SND_PCM_FORMAT_U24_3LE,
	U243BE = SND_PCM_FORMAT_U24_3BE,
	S203LE = SND_PCM_FORMAT_S20_3LE,
	S203BE = SND_PCM_FORMAT_S20_3BE,
	U203LE = SND_PCM_FORMAT_U20_3LE,
	U203BE = SND_PCM_FORMAT_U20_3BE,
	S183LE = SND_PCM_FORMAT_S18_3LE,
	S183BE = SND_PCM_FORMAT_S18_3BE,
	U183LE = SND_PCM_FORMAT_U18_3LE,
	U183BE = SND_PCM_FORMAT_U18_3BE,
	G72324 = SND_PCM_FORMAT_G723_24,
	G723241B = SND_PCM_FORMAT_G723_24_1B,
	G72340 = SND_PCM_FORMAT_G723_40,
	G723401B = SND_PCM_FORMAT_G723_40_1B,
	DSDU8 = SND_PCM_FORMAT_DSD_U8,
	DSDU16LE = SND_PCM_FORMAT_DSD_U16_LE,
	DSDU32LE = SND_PCM_FORMAT_DSD_U32_LE,
	DSDU16BE = SND_PCM_FORMAT_DSD_U16_BE,
	DSDU32BE = SND_PCM_FORMAT_DSD_U32_BE,
);

impl Format {
	pub const fn s16() -> Format {
		<i16 as IoFormat>::FORMAT
	}
	pub const fn u16() -> Format {
		<u16 as IoFormat>::FORMAT
	}
	pub const fn s32() -> Format {
		<i32 as IoFormat>::FORMAT
	}
	pub const fn u32() -> Format {
		<u32 as IoFormat>::FORMAT
	}
	pub const fn float() -> Format {
		<f32 as IoFormat>::FORMAT
	}
	pub const fn float64() -> Format {
		<f64 as IoFormat>::FORMAT
	}

	#[cfg(target_endian = "little")]
	pub const fn s24() -> Format {
		Format::S24LE
	}
	#[cfg(target_endian = "big")]
	pub const fn s24() -> Format {
		Format::S24BE
	}

	#[cfg(target_endian = "little")]
	pub const fn s24_3() -> Format {
		Format::S243LE
	}
	#[cfg(target_endian = "big")]
	pub const fn s24_3() -> Format {
		Format::S243BE
	}

	#[cfg(target_endian = "little")]
	pub const fn u24() -> Format {
		Format::U24LE
	}
	#[cfg(target_endian = "big")]
	pub const fn u24() -> Format {
		Format::U24BE
	}

	#[cfg(target_endian = "little")]
	pub const fn u24_3() -> Format {
		Format::U243LE
	}
	#[cfg(target_endian = "big")]
	pub const fn u24_3() -> Format {
		Format::U243BE
	}

	#[cfg(target_endian = "little")]
	pub const fn s20() -> Format {
		Format::S20LE
	}
	#[cfg(target_endian = "big")]
	pub const fn s20() -> Format {
		Format::S20BE
	}

	#[cfg(target_endian = "little")]
	pub const fn s20_3() -> Format {
		Format::S203LE
	}
	#[cfg(target_endian = "big")]
	pub const fn s20_3() -> Format {
		Format::S203BE
	}

	#[cfg(target_endian = "little")]
	pub const fn u20() -> Format {
		Format::U20LE
	}
	#[cfg(target_endian = "big")]
	pub const fn u20() -> Format {
		Format::U20BE
	}

	#[cfg(target_endian = "little")]
	pub const fn u20_3() -> Format {
		Format::U203LE
	}
	#[cfg(target_endian = "big")]
	pub const fn u20_3() -> Format {
		Format::U203BE
	}

	#[cfg(target_endian = "little")]
	pub const fn s18_3() -> Format {
		Format::S183LE
	}
	#[cfg(target_endian = "big")]
	pub const fn s18_3() -> Format {
		Format::S183BE
	}

	#[cfg(target_endian = "little")]
	pub const fn u18_3() -> Format {
		Format::U183LE
	}
	#[cfg(target_endian = "big")]
	pub const fn u18_3() -> Format {
		Format::U183BE
	}

	#[cfg(target_endian = "little")]
	pub const fn dsd_u16() -> Format {
		Format::DSDU16LE
	}
	#[cfg(target_endian = "big")]
	pub const fn dsd_u16() -> Format {
		Format::DSDU16BE
	}

	#[cfg(target_endian = "little")]
	pub const fn dsd_u32() -> Format {
		Format::DSDU32LE
	}
	#[cfg(target_endian = "big")]
	pub const fn dsd_u32() -> Format {
		Format::DSDU32BE
	}

	#[cfg(target_endian = "little")]
	pub const fn iec958_subframe() -> Format {
		Format::IEC958SubframeLE
	}
	#[cfg(target_endian = "big")]
	pub const fn iec958_subframe() -> Format {
		Format::IEC958SubframeBE
	}
}
/// Native Rust sample types whose bit patterns are valid PCM samples.
pub trait IoFormat: Copy + private::Sealed {
	const FORMAT: Format;
}

impl IoFormat for i8 {
	const FORMAT: Format = Format::S8;
}
impl IoFormat for u8 {
	const FORMAT: Format = Format::U8;
}

impl IoFormat for i16 {
	#[cfg(target_endian = "little")]
	const FORMAT: Format = Format::S16LE;
	#[cfg(target_endian = "big")]
	const FORMAT: Format = Format::S16BE;
}
impl IoFormat for u16 {
	#[cfg(target_endian = "little")]
	const FORMAT: Format = Format::U16LE;
	#[cfg(target_endian = "big")]
	const FORMAT: Format = Format::U16BE;
}
impl IoFormat for i32 {
	#[cfg(target_endian = "little")]
	const FORMAT: Format = Format::S32LE;
	#[cfg(target_endian = "big")]
	const FORMAT: Format = Format::S32BE;
}
impl IoFormat for u32 {
	#[cfg(target_endian = "little")]
	const FORMAT: Format = Format::U32LE;
	#[cfg(target_endian = "big")]
	const FORMAT: Format = Format::U32BE;
}
impl IoFormat for f32 {
	#[cfg(target_endian = "little")]
	const FORMAT: Format = Format::FloatLE;
	#[cfg(target_endian = "big")]
	const FORMAT: Format = Format::FloatBE;
}
impl IoFormat for f64 {
	#[cfg(target_endian = "little")]
	const FORMAT: Format = Format::Float64LE;
	#[cfg(target_endian = "big")]
	const FORMAT: Format = Format::Float64BE;
}

alsa_enum!(
	/// [SND_PCM_ACCESS_xxx](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) constants
	Access, ALL_ACCESSES[5],

	MMapInterleaved = SND_PCM_ACCESS_MMAP_INTERLEAVED,
	MMapNonInterleaved = SND_PCM_ACCESS_MMAP_NONINTERLEAVED,
	MMapComplex = SND_PCM_ACCESS_MMAP_COMPLEX,
	RWInterleaved = SND_PCM_ACCESS_RW_INTERLEAVED,
	RWNonInterleaved = SND_PCM_ACCESS_RW_NONINTERLEAVED,
);

alsa_enum!(
	/// [SND_PCM_TSTAMP_TYPE_xxx](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) constants
	TstampType, ALL_TSTAMP_TYPES[3],

	Gettimeofday = SND_PCM_TSTAMP_TYPE_GETTIMEOFDAY,
	Monotonic = SND_PCM_TSTAMP_TYPE_MONOTONIC,
	MonotonicRaw = SND_PCM_TSTAMP_TYPE_MONOTONIC_RAW,
);

/// [snd_pcm_hw_params_t](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m___h_w___params.html) wrapper
pub struct HwParams<'a>(*mut alsa::snd_pcm_hw_params_t, &'a PCM);

impl<'a> Drop for HwParams<'a> {
	fn drop(&mut self) {
		unsafe { crate::loaded().snd_pcm_hw_params_free(self.0) };
	}
}

impl<'a> HwParams<'a> {
	fn new(a: &'a PCM) -> Result<HwParams<'a>> {
		let mut p = ptr::null_mut();
		acheck!(snd_pcm_hw_params_malloc(&mut p)).map(|_| HwParams(p, a))
	}

	pub fn any(a: &'a PCM) -> Result<HwParams<'a>> {
		HwParams::new(a).and_then(|p| acheck!(snd_pcm_hw_params_any(a.0, p.0)).map(|_| p))
	}

	pub fn get_rate_resample(&self) -> Result<bool> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_rate_resample((self.1).0, self.0, &mut v)).map(|_| v != 0)
	}

	pub fn set_rate_resample(&self, resample: bool) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_rate_resample(
			(self.1).0,
			self.0,
			if resample { 1 } else { 0 }
		))
		.map(|_| ())
	}

	pub fn set_channels_near(&self, v: u32) -> Result<u32> {
		let mut r = v;
		acheck!(snd_pcm_hw_params_set_channels_near((self.1).0, self.0, &mut r)).map(|_| r)
	}

	pub fn set_channels(&self, v: u32) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_channels((self.1).0, self.0, v as c_uint)).map(|_| ())
	}

	pub fn get_channels(&self) -> Result<u32> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_channels(self.0, &mut v)).map(|_| v)
	}

	pub fn get_channels_max(&self) -> Result<u32> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_channels_max(self.0, &mut v)).map(|_| v)
	}

	pub fn get_channels_min(&self) -> Result<u32> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_channels_min(self.0, &mut v)).map(|_| v)
	}

	pub fn test_channels(&self, v: u32) -> Result<()> {
		acheck!(snd_pcm_hw_params_test_channels((self.1).0, self.0, v as c_uint)).map(|_| ())
	}

	pub fn set_rate_near(&self, v: u32, dir: ValueOr) -> Result<u32> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_rate_near(pcm, params, r, d))
		})
	}

	pub fn set_rate(&self, v: u32, dir: ValueOr) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_rate(
			(self.1).0,
			self.0,
			v as c_uint,
			dir as c_int
		))
		.map(|_| ())
	}

	pub fn get_rate(&self) -> Result<u32> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_rate(self.0, &mut v, &mut d)).map(|_| v)
	}

	pub fn get_rate_max(&self) -> Result<u32> {
		let mut v = 0;
		// Note on the null ptr: if this ptr is not null, then the value behind it is replaced with
		// -1 if the suprenum is not in the set (i.e. it's an open range), 0 otherwise. This could
		// be returned along with the value, but it's safe to pass a null ptr in, in which case the
		// pointer is not dereferenced.
		acheck!(snd_pcm_hw_params_get_rate_max(self.0, &mut v, ptr::null_mut())).map(|_| v)
	}

	pub fn get_rate_min(&self) -> Result<u32> {
		let mut v = 0;
		// Note on the null ptr: see get_rate_max but read +1 and infinum instead of -1 and
		// suprenum.
		acheck!(snd_pcm_hw_params_get_rate_min(self.0, &mut v, ptr::null_mut())).map(|_| v)
	}

	pub fn test_rate(&self, rate: u32) -> Result<()> {
		acheck!(snd_pcm_hw_params_test_rate((self.1).0, self.0, rate as c_uint, 0)).map(|_| ())
	}

	pub fn set_format(&self, v: Format) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_format((self.1).0, self.0, v as c_int)).map(|_| ())
	}

	pub fn get_format(&self) -> Result<Format> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_format(self.0, &mut v))
			.and_then(|_| Format::from_c_int(v, "snd_pcm_hw_params_get_format"))
	}

	pub fn test_format(&self, v: Format) -> Result<()> {
		acheck!(snd_pcm_hw_params_test_format((self.1).0, self.0, v as c_int)).map(|_| ())
	}

	pub fn test_access(&self, v: Access) -> Result<()> {
		acheck!(snd_pcm_hw_params_test_access((self.1).0, self.0, v as c_uint)).map(|_| ())
	}

	pub fn set_access(&self, v: Access) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_access((self.1).0, self.0, v as c_uint)).map(|_| ())
	}

	pub fn get_access(&self) -> Result<Access> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_access(self.0, &mut v))
			.and_then(|_| Access::from_c_int(v as c_int, "snd_pcm_hw_params_get_access"))
	}

	pub fn set_period_size_near(&self, v: UFrames, dir: ValueOr) -> Result<UFrames> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_period_size_near(pcm, params, r, d))
		})
	}

	pub fn set_period_size(&self, v: UFrames, dir: ValueOr) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_period_size((self.1).0, self.0, v, dir as c_int)).map(|_| ())
	}

	pub fn set_period_time_near(&self, v: u32, dir: ValueOr) -> Result<u32> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_period_time_near(pcm, params, r, d))
		})
	}

	pub fn get_period_time(&self) -> Result<u32> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_period_time(self.0, &mut v, &mut d)).map(|_| v)
	}
	pub fn get_period_size(&self) -> Result<UFrames> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_period_size(self.0, &mut v, &mut d)).map(|_| v)
	}

	pub fn get_period_size_min(&self) -> Result<UFrames> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_period_size_min(self.0, &mut v, &mut d)).map(|_| v)
	}

	pub fn get_period_size_max(&self) -> Result<UFrames> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_period_size_max(self.0, &mut v, &mut d)).map(|_| v)
	}

	pub fn set_periods_near(&self, v: u32, dir: ValueOr) -> Result<u32> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_periods_near(pcm, params, r, d))
		})
	}

	pub fn set_periods(&self, v: u32, dir: ValueOr) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_periods(
			(self.1).0,
			self.0,
			v as c_uint,
			dir as c_int
		))
		.map(|_| ())
	}
	pub fn set_buffer_size_near(&self, v: UFrames) -> Result<UFrames> {
		let mut r = v;
		acheck!(snd_pcm_hw_params_set_buffer_size_near((self.1).0, self.0, &mut r)).map(|_| r)
	}

	pub fn set_buffer_size(&self, v: UFrames) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_buffer_size((self.1).0, self.0, v)).map(|_| ())
	}

	pub fn set_buffer_time_near(&self, v: u32, dir: ValueOr) -> Result<u32> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_buffer_time_near(pcm, params, r, d))
		})
	}

	fn set_near_dir<T>(
		&self,
		mut value: T,
		dir: ValueOr,
		f: impl FnOnce(*mut alsa::snd_pcm_t, *mut alsa::snd_pcm_hw_params_t, &mut T, &mut c_int) -> Result<c_int>,
	) -> Result<T> {
		let mut d = dir as c_int;
		f((self.1).0, self.0, &mut value, &mut d).map(|_| value)
	}

	pub fn get_buffer_size(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_buffer_size(self.0, &mut v)).map(|_| v)
	}

	pub fn get_buffer_size_min(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_buffer_size_min(self.0, &mut v)).map(|_| v)
	}

	pub fn get_buffer_size_max(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_buffer_size_max(self.0, &mut v)).map(|_| v)
	}
	/// Returns true if the alsa stream can be paused, false if not.
	///
	/// This function should only be called when the configuration space contains a single
	/// configuration. Call `PCM::hw_params` to choose a single configuration from the
	/// configuration space.
	pub fn can_pause(&self) -> bool {
		unsafe { crate::loaded().snd_pcm_hw_params_can_pause(self.0) != 0 }
	}

	/// Returns true if the alsa stream can be resumed, false if not.
	///
	/// This function should only be called when the configuration space contains a single
	/// configuration. Call `PCM::hw_params` to choose a single configuration from the
	/// configuration space.
	pub fn can_resume(&self) -> bool {
		unsafe { crate::loaded().snd_pcm_hw_params_can_resume(self.0) != 0 }
	}

	/// Returns true if the alsa stream supports the provided `AudioTstampType`, false if not.
	///
	/// This function should only be called when the configuration space contains a single
	/// configuration. Call `PCM::hw_params` to choose a single configuration from the
	/// configuration space.
	pub fn supports_audio_ts_type(&self, type_: AudioTstampType) -> bool {
		unsafe { crate::loaded().snd_pcm_hw_params_supports_audio_ts_type(self.0, type_ as libc::c_int) != 0 }
	}
}
/// [snd_pcm_sw_params_t](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m___s_w___params.html) wrapper
pub struct SwParams<'a>(*mut alsa::snd_pcm_sw_params_t, &'a PCM);

impl<'a> Drop for SwParams<'a> {
	fn drop(&mut self) {
		unsafe { crate::loaded().snd_pcm_sw_params_free(self.0) };
	}
}

impl<'a> SwParams<'a> {
	fn new(a: &'a PCM) -> Result<SwParams<'a>> {
		let mut p = ptr::null_mut();
		acheck!(snd_pcm_sw_params_malloc(&mut p)).map(|_| SwParams(p, a))
	}

	pub fn set_avail_min(&self, v: UFrames) -> Result<()> {
		acheck!(snd_pcm_sw_params_set_avail_min((self.1).0, self.0, v)).map(|_| ())
	}

	pub fn get_avail_min(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_avail_min(self.0, &mut v)).map(|_| v)
	}

	pub fn get_boundary(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_boundary(self.0, &mut v)).map(|_| v)
	}

	pub fn set_start_threshold(&self, v: UFrames) -> Result<()> {
		acheck!(snd_pcm_sw_params_set_start_threshold((self.1).0, self.0, v)).map(|_| ())
	}

	pub fn get_start_threshold(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_start_threshold(self.0, &mut v)).map(|_| v)
	}

	pub fn set_stop_threshold(&self, v: UFrames) -> Result<()> {
		acheck!(snd_pcm_sw_params_set_stop_threshold((self.1).0, self.0, v)).map(|_| ())
	}

	pub fn get_stop_threshold(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_stop_threshold(self.0, &mut v)).map(|_| v)
	}

	pub fn set_tstamp_mode(&self, v: bool) -> Result<()> {
		let z = if v {
			alsa::SND_PCM_TSTAMP_ENABLE
		} else {
			alsa::SND_PCM_TSTAMP_NONE
		};
		acheck!(snd_pcm_sw_params_set_tstamp_mode((self.1).0, self.0, z)).map(|_| ())
	}

	pub fn get_tstamp_mode(&self) -> Result<bool> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_tstamp_mode(self.0, &mut v)).map(|_| v != 0)
	}

	pub fn set_tstamp_type(&self, v: TstampType) -> Result<()> {
		acheck!(snd_pcm_sw_params_set_tstamp_type((self.1).0, self.0, v as u32)).map(|_| ())
	}

	pub fn get_tstamp_type(&self) -> Result<TstampType> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_tstamp_type(self.0, &mut v))?;
		TstampType::from_c_int(v as c_int, "snd_pcm_sw_params_get_tstamp_type")
	}
}
alsa_enum!(
	#[non_exhaustive]
	/// [SND_PCM_AUDIO_TSTAMP_TYPE_xxx](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) constants
	AudioTstampType,
	ALL_AUDIO_TSTAMP_TYPES[6],
	Compat = SND_PCM_AUDIO_TSTAMP_TYPE_COMPAT,
	Default = SND_PCM_AUDIO_TSTAMP_TYPE_DEFAULT,
	Link = SND_PCM_AUDIO_TSTAMP_TYPE_LINK,
	LinkAbsolute = SND_PCM_AUDIO_TSTAMP_TYPE_LINK_ABSOLUTE,
	LinkEstimated = SND_PCM_AUDIO_TSTAMP_TYPE_LINK_ESTIMATED,
	LinkSynchronized = SND_PCM_AUDIO_TSTAMP_TYPE_LINK_SYNCHRONIZED,
);

mod private {
	pub trait Sealed {}
}
impl private::Sealed for u8 {}
impl private::Sealed for i8 {}
impl private::Sealed for u16 {}
impl private::Sealed for i16 {}
impl private::Sealed for u32 {}
impl private::Sealed for i32 {}
impl private::Sealed for f32 {}
impl private::Sealed for f64 {}

/// An ALSA-owned PCM status snapshot.
pub struct Status(*mut alsa::snd_pcm_status_t);

impl Drop for Status {
	fn drop(&mut self) {
		unsafe { crate::loaded().snd_pcm_status_free(self.0) }
	}
}

impl Status {
	/// Read the snapshot's stream state; an unknown value fails with `ENOTSUP`.
	pub fn get_state(&self) -> Result<State> {
		State::from_c_int(
			unsafe { crate::loaded().snd_pcm_status_get_state(self.0) } as _,
			"snd_pcm_status_get_state",
		)
	}
	pub fn get_delay(&self) -> Frames {
		unsafe { crate::loaded().snd_pcm_status_get_delay(self.0) }
	}
	pub fn get_avail(&self) -> UFrames {
		unsafe { crate::loaded().snd_pcm_status_get_avail(self.0) }
	}
	/// Return the status timestamp on the configured clock.
	pub fn get_htstamp(&self) -> Timestamp {
		Timestamp::read(|out| unsafe { crate::loaded().snd_pcm_status_get_htstamp(self.0, out) })
	}
	/// Return the stream trigger timestamp.
	pub fn get_trigger_htstamp(&self) -> Timestamp {
		Timestamp::read(|out| unsafe { crate::loaded().snd_pcm_status_get_trigger_htstamp(self.0, out) })
	}
	/// Return the audio hardware timestamp.
	pub fn get_audio_htstamp(&self) -> Timestamp {
		Timestamp::read(|out| unsafe { crate::loaded().snd_pcm_status_get_audio_htstamp(self.0, out) })
	}
}
/// Select the audio timestamp clock for a status query.
#[derive(Default)]
pub struct StatusBuilder {
	clock: Option<(AudioTstampType, bool)>,
}
impl StatusBuilder {
	pub fn new() -> Self {
		Self::default()
	}
	pub fn audio_htstamp_config(self, clock: AudioTstampType, report_delay: bool) -> Self {
		Self {
			clock: Some((clock, report_delay)),
		}
	}
	pub fn build(self, pcm: &PCM) -> Result<Status> {
		let mut raw = ptr::null_mut();
		acheck!(snd_pcm_status_malloc(&mut raw))?;
		let status = Status(raw);
		if let Some((clock, delay)) = self.clock {
			let mut config: alsa::snd_pcm_audio_tstamp_config_t = unsafe { std::mem::zeroed() };
			config.set_type_requested(clock as _);
			config.set_report_delay(delay.into());
			unsafe { crate::loaded().snd_pcm_status_set_audio_htstamp_config(raw, &mut config) };
		}
		acheck!(snd_pcm_status(pcm.0, raw))?;
		Ok(status)
	}
}

/// Interleaved transfers in the stream's negotiated sample type.
pub struct IO<'a, S> {
	pcm: &'a mut PCM,
	channels: usize,
	sample: std::marker::PhantomData<S>,
}

impl PCM {
	pub fn io_checked<S: IoFormat>(&mut self) -> Result<IO<'_, S>> {
		let hw = self.hw_params_current()?;
		if hw.get_format()? != S::FORMAT || hw.get_access()? != Access::RWInterleaved {
			return Err(Error::invalid("interleaved IO format"));
		}
		let channels = hw.get_channels()? as usize;
		if channels == 0 {
			return Err(Error::invalid("zero PCM channels"));
		}
		drop(hw);
		Ok(IO {
			pcm: self,
			channels,
			sample: std::marker::PhantomData,
		})
	}
}
impl<S: IoFormat> IO<'_, S> {
	fn frames(&self, samples: usize, direction: Direction) -> Result<alsa::snd_pcm_uframes_t> {
		if self.pcm.1 != direction || !samples.is_multiple_of(self.channels) {
			return Err(Error::invalid("PCM direction or partial frame"));
		}
		Ok((samples / self.channels) as _)
	}
	pub fn writei(&self, samples: &[S]) -> Result<usize> {
		let frames = self.frames(samples.len(), Direction::Playback)?;
		acheck!(snd_pcm_writei(self.pcm.0, samples.as_ptr().cast(), frames)).map(|n| n as usize)
	}
	pub fn readi(&self, samples: &mut [S]) -> Result<usize> {
		let frames = self.frames(samples.len(), Direction::Capture)?;
		acheck!(snd_pcm_readi(self.pcm.0, samples.as_mut_ptr().cast(), frames)).map(|n| n as usize)
	}
}

#[cfg(test)]
mod test;
