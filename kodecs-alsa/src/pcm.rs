//! PCM streams, parameter negotiation and timestamped status.
use crate::alsa;
pub(crate) mod timestamp;
pub use timestamp::Timestamp;

use libc::{c_int, c_short, c_uint, c_ushort, pollfd};

use core::ffi::CStr;

use super::error::*;
use super::{Direction, ValueOr, poll};
use core::ptr;
/// [snd_pcm_sframes_t](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html): a signed
/// frame count. A frame holds one sample for every channel.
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

	/// The card index, or a negative value for a device not on a card.
	pub fn get_card(&self) -> i32 {
		unsafe { crate::loaded().snd_pcm_info_get_card(self.0) }
	}

	/// The PCM device index on the card.
	pub fn get_device(&self) -> u32 {
		unsafe { crate::loaded().snd_pcm_info_get_device(self.0) }
	}

	/// The subdevice index within the device.
	pub fn get_subdevice(&self) -> u32 {
		unsafe { crate::loaded().snd_pcm_info_get_subdevice(self.0) }
	}

	/// The device ID, such as `ALC892 Analog`.
	pub fn get_id(&self) -> Result<&str> {
		let c = unsafe { crate::loaded().snd_pcm_info_get_id(self.0) };
		unsafe { from_const("snd_pcm_info_get_id", c) }
	}

	/// The device name.
	pub fn get_name(&self) -> Result<&str> {
		let c = unsafe { crate::loaded().snd_pcm_info_get_name(self.0) };
		unsafe { from_const("snd_pcm_info_get_name", c) }
	}

	/// The subdevice name, such as `subdevice #0`.
	pub fn get_subdevice_name(&self) -> Result<&str> {
		let c = unsafe { crate::loaded().snd_pcm_info_get_subdevice_name(self.0) };
		unsafe { from_const("snd_pcm_info_get_subdevice_name", c) }
	}

	/// Read the stream direction; an unknown value fails with `ENOTSUP`.
	pub fn get_stream(&self) -> Result<Direction> {
		direction_from_c(unsafe { crate::loaded().snd_pcm_info_get_stream(self.0) })
	}

	/// How many subdevices the device has in this direction.
	pub fn get_subdevices_count(&self) -> u32 {
		unsafe { crate::loaded().snd_pcm_info_get_subdevices_count(self.0) }
	}

	/// How many of those subdevices are not open.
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
	/// Open a playback or capture stream by its ALSA device name, such as `c"default"` or
	/// `c"hw:0,0"`.
	///
	/// The stream starts in [`State::Open`]; negotiate it with [`HwParams::any`] and
	/// [`PCM::hw_params`] before transferring samples. A busy device fails with `EBUSY` when
	/// `nonblock` is set, and blocks until it is free otherwise. `nonblock` also makes transfers
	/// and [`PCM::drain`] fail with `EAGAIN` instead of blocking; [`PCM::wait`] still honors its
	/// timeout.
	pub fn open(name: &CStr, dir: Direction, nonblock: bool) -> Result<PCM> {
		let mut r = ptr::null_mut();
		let stream = match dir {
			Direction::Capture => alsa::SND_PCM_STREAM_CAPTURE,
			Direction::Playback => alsa::SND_PCM_STREAM_PLAYBACK,
		};
		let flags = if nonblock { alsa::SND_PCM_NONBLOCK as c_int } else { 0 };
		acheck!(snd_pcm_open(&mut r, name.as_ptr(), stream, flags)).map(|_| PCM(r, dir))
	}

	/// Start the stream: [`State::Prepared`] becomes [`State::Running`].
	///
	/// Without this call, the stream starts on its own once a transfer reaches the start threshold
	/// ([`SwParams::set_start_threshold`]).
	pub fn start(&self) -> Result<()> {
		acheck!(snd_pcm_start(self.0)).map(|_| ())
	}
	/// Stop the stream immediately, discarding pending frames, and return to [`State::Setup`].
	///
	/// The stream keeps its parameters; call [`PCM::prepare`] to use it again. Dropping the
	/// `PCM` handle closes it instead.
	pub fn drop(&self) -> Result<()> {
		acheck!(snd_pcm_drop(self.0)).map(|_| ())
	}
	/// Pause (`true`) or unpause (`false`) a running stream, keeping its buffered frames.
	///
	/// Fails unless the hardware supports it; see [`HwParams::can_pause`].
	pub fn pause(&self, pause: bool) -> Result<()> {
		acheck!(snd_pcm_pause(self.0, if pause { 1 } else { 0 })).map(|_| ())
	}
	/// Resume a [`State::Suspended`] stream after system sleep, keeping its position.
	///
	/// Fails with `EAGAIN` while the device is still waking, and with `ENOSYS` when the hardware
	/// cannot resume; call [`PCM::prepare`] then. [`PCM::recover`] handles both.
	pub fn resume(&self) -> Result<()> {
		acheck!(snd_pcm_resume(self.0)).map(|_| ())
	}
	/// Stop the stream after its pending frames, then return to [`State::Setup`].
	///
	/// Playback plays every written frame first, blocking unless the stream is nonblocking, which
	/// fails with `EAGAIN` and continues in [`State::Draining`]. Capture stops at once; it stays in
	/// [`State::Draining`] until the remaining frames are read.
	pub fn drain(&self) -> Result<()> {
		acheck!(snd_pcm_drain(self.0)).map(|_| ())
	}
	/// Ready a stopped stream, such as after [`PCM::drop`] or an xrun, for transfers: it becomes
	/// [`State::Prepared`] with an empty buffer.
	pub fn prepare(&self) -> Result<()> {
		acheck!(snd_pcm_prepare(self.0)).map(|_| ())
	}
	/// Discard buffered frames and reset the delay to zero without changing the state.
	pub fn reset(&self) -> Result<()> {
		acheck!(snd_pcm_reset(self.0)).map(|_| ())
	}
	/// Recover from a failed transfer, given ALSA's negative return code `err`.
	///
	/// `-EPIPE` (xrun) prepares the stream, `-ESTRPIPE` (suspend) resumes it or prepares it when
	/// resuming fails, and `-EINTR` needs nothing; other codes fail with that error. The recovered
	/// stream restarts as [`PCM::start`] describes. `silent` stops ALSA printing the recovery to
	/// stderr. Prefer [`PCM::try_recover`], which takes an [`Error`].
	pub fn recover(&self, err: c_int, silent: bool) -> Result<()> {
		acheck!(snd_pcm_recover(self.0, err, if silent { 1 } else { 0 })).map(|_| ())
	}

	/// Recover from an [`Error`] a transfer returned, as [`PCM::recover`] does.
	///
	/// Returns Ok when the stream recovered, the original error when it is not an ALSA errno,
	/// and the recovery's error otherwise.
	pub fn try_recover(&self, err: Error, silent: bool) -> Result<()> {
		match err {
			Error::Alsa(_, errno) if errno > 0 => self.recover(-errno, silent),
			err => Err(err),
		}
	}

	/// Block until the stream is ready to transfer, returning `false` on timeout.
	///
	/// `None` waits forever. Fails with `EPIPE` or `ESTRPIPE` when an xrun or suspend interrupts
	/// the wait; a `timeout_ms` beyond `i32::MAX` fails with `EINVAL`.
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

	/// Frames ready to read or write, without syncing the hardware position first.
	///
	/// Cheap enough for a transfer loop, but only as fresh as the last sync, such as after a
	/// [`PCM::wait`] wakeup. Fails with `EPIPE` after an xrun.
	pub fn avail_update(&self) -> Result<Frames> {
		acheck!(snd_pcm_avail_update(self.0))
	}
	/// Frames ready to read or write, after syncing the hardware position.
	pub fn avail(&self) -> Result<Frames> {
		acheck!(snd_pcm_avail(self.0))
	}

	/// [`PCM::avail`] and [`PCM::delay`] read together, as `(avail, delay)`.
	pub fn avail_delay(&self) -> Result<(Frames, Frames)> {
		let (mut a, mut d) = (0, 0);
		acheck!(snd_pcm_avail_delay(self.0, &mut a, &mut d)).map(|_| (a, d))
	}
	/// The stream latency in frames.
	///
	/// For playback, how long until a frame written now is heard; for capture, how long ago the
	/// oldest unread frame was captured.
	pub fn delay(&self) -> Result<Frames> {
		let mut d = 0;
		acheck!(snd_pcm_delay(self.0, &mut d)).map(|_| d)
	}

	/// Snapshot the stream's state, position and timestamps.
	///
	/// Use [`StatusBuilder`] to choose an audio timestamp clock.
	pub fn status(&self) -> Result<Status> {
		StatusBuilder::new().build(self)
	}
	/// Install hardware parameters negotiated on this stream, then [`PCM::prepare`] it.
	///
	/// ALSA picks one configuration from the remaining space. `h` must come from this `PCM`,
	/// or the call fails with `EINVAL`.
	pub fn hw_params(&self, h: &HwParams) -> Result<()> {
		if !std::ptr::eq(self, h.1) {
			return Err(Error::invalid("hw_params"));
		}
		acheck!(snd_pcm_hw_params(self.0, h.0)).map(|_| ())
	}

	/// Read the installed hardware configuration, after [`PCM::hw_params`].
	pub fn hw_params_current(&self) -> Result<HwParams<'_>> {
		HwParams::new(self).and_then(|h| acheck!(snd_pcm_hw_params_current(self.0, h.0)).map(|_| h))
	}

	/// Install software parameters read from this stream.
	///
	/// `h` must come from this `PCM`, or the call fails with `EINVAL`.
	pub fn sw_params(&self, h: &SwParams) -> Result<()> {
		if !std::ptr::eq(self, h.1) {
			return Err(Error::invalid("sw_params"));
		}
		acheck!(snd_pcm_sw_params(self.0, h.0)).map(|_| ())
	}

	/// Read the installed software parameters, to adjust and pass to [`PCM::sw_params`].
	pub fn sw_params_current(&self) -> Result<SwParams<'_>> {
		SwParams::new(self).and_then(|h| acheck!(snd_pcm_sw_params_current(self.0, h.0)).map(|_| h))
	}

	/// The installed `(buffer_size, period_size)`, in frames.
	pub fn get_params(&self) -> Result<(UFrames, UFrames)> {
		let mut buffer_size = 0;
		let mut period_size = 0;
		acheck!(snd_pcm_get_params(self.0, &mut buffer_size, &mut period_size)).map(|_| (buffer_size, period_size))
	}

	/// Describe the stream's card, device and subdevice.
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

	/// Opened, with no hardware parameters installed.
	Open = SND_PCM_STATE_OPEN,
	/// Hardware parameters installed, but not prepared; [`PCM::drop`] and [`PCM::drain`] end here.
	Setup = SND_PCM_STATE_SETUP,
	/// Ready to start.
	Prepared = SND_PCM_STATE_PREPARED,
	/// Transferring frames.
	Running = SND_PCM_STATE_RUNNING,
	/// Stopped by an underrun (playback) or overrun (capture); transfers fail with `EPIPE`.
	XRun = SND_PCM_STATE_XRUN,
	/// Stopping after [`PCM::drain`]: playback plays its remaining frames, and capture waits for
	/// its remaining frames to be read.
	Draining = SND_PCM_STATE_DRAINING,
	/// Paused by [`PCM::pause`].
	Paused = SND_PCM_STATE_PAUSED,
	/// Suspended by system sleep; transfers fail with `ESTRPIPE`.
	Suspended = SND_PCM_STATE_SUSPENDED,
	/// The device was removed; every call fails with `ENODEV`.
	Disconnected = SND_PCM_STATE_DISCONNECTED,
);

alsa_enum!(
	#[non_exhaustive]
	/// [SND_PCM_FORMAT_xxx](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) constants
	Format,
	ALL_FORMATS[52],
	/// No format, as reported for an unset or unrecognized format.
	Unknown = SND_PCM_FORMAT_UNKNOWN,
	/// Signed 8-bit.
	S8 = SND_PCM_FORMAT_S8,
	/// Unsigned 8-bit.
	U8 = SND_PCM_FORMAT_U8,
	/// Signed 16-bit, little-endian.
	S16LE = SND_PCM_FORMAT_S16_LE,
	/// Signed 16-bit, big-endian.
	S16BE = SND_PCM_FORMAT_S16_BE,
	/// Unsigned 16-bit, little-endian.
	U16LE = SND_PCM_FORMAT_U16_LE,
	/// Unsigned 16-bit, big-endian.
	U16BE = SND_PCM_FORMAT_U16_BE,
	/// Signed 24-bit in the low bits of 32, little-endian.
	S24LE = SND_PCM_FORMAT_S24_LE,
	/// Signed 24-bit in the low bits of 32, big-endian.
	S24BE = SND_PCM_FORMAT_S24_BE,
	/// Unsigned 24-bit in the low bits of 32, little-endian.
	U24LE = SND_PCM_FORMAT_U24_LE,
	/// Unsigned 24-bit in the low bits of 32, big-endian.
	U24BE = SND_PCM_FORMAT_U24_BE,
	/// Signed 32-bit, little-endian.
	S32LE = SND_PCM_FORMAT_S32_LE,
	/// Signed 32-bit, big-endian.
	S32BE = SND_PCM_FORMAT_S32_BE,
	/// Unsigned 32-bit, little-endian.
	U32LE = SND_PCM_FORMAT_U32_LE,
	/// Unsigned 32-bit, big-endian.
	U32BE = SND_PCM_FORMAT_U32_BE,
	/// 32-bit float in -1.0..=1.0, little-endian.
	FloatLE = SND_PCM_FORMAT_FLOAT_LE,
	/// 32-bit float in -1.0..=1.0, big-endian.
	FloatBE = SND_PCM_FORMAT_FLOAT_BE,
	/// 64-bit float in -1.0..=1.0, little-endian.
	Float64LE = SND_PCM_FORMAT_FLOAT64_LE,
	/// 64-bit float in -1.0..=1.0, big-endian.
	Float64BE = SND_PCM_FORMAT_FLOAT64_BE,
	/// IEC 958 (S/PDIF) 32-bit subframe, little-endian.
	IEC958SubframeLE = SND_PCM_FORMAT_IEC958_SUBFRAME_LE,
	/// IEC 958 (S/PDIF) 32-bit subframe, big-endian.
	IEC958SubframeBE = SND_PCM_FORMAT_IEC958_SUBFRAME_BE,
	/// G.711 μ-law, 8 bits.
	MuLaw = SND_PCM_FORMAT_MU_LAW,
	/// G.711 A-law, 8 bits.
	ALaw = SND_PCM_FORMAT_A_LAW,
	/// IMA ADPCM, 4 bits.
	ImaAdPCM = SND_PCM_FORMAT_IMA_ADPCM,
	/// MPEG-encoded audio.
	MPEG = SND_PCM_FORMAT_MPEG,
	/// GSM-encoded audio.
	GSM = SND_PCM_FORMAT_GSM,
	/// Signed 20-bit in the low bits of 32, little-endian.
	S20LE = SND_PCM_FORMAT_S20_LE,
	/// Signed 20-bit in the low bits of 32, big-endian.
	S20BE = SND_PCM_FORMAT_S20_BE,
	/// Unsigned 20-bit in the low bits of 32, little-endian.
	U20LE = SND_PCM_FORMAT_U20_LE,
	/// Unsigned 20-bit in the low bits of 32, big-endian.
	U20BE = SND_PCM_FORMAT_U20_BE,
	/// A driver-specific format.
	Special = SND_PCM_FORMAT_SPECIAL,
	/// Signed 24-bit packed in 3 bytes, little-endian.
	S243LE = SND_PCM_FORMAT_S24_3LE,
	/// Signed 24-bit packed in 3 bytes, big-endian.
	S243BE = SND_PCM_FORMAT_S24_3BE,
	/// Unsigned 24-bit packed in 3 bytes, little-endian.
	U243LE = SND_PCM_FORMAT_U24_3LE,
	/// Unsigned 24-bit packed in 3 bytes, big-endian.
	U243BE = SND_PCM_FORMAT_U24_3BE,
	/// Signed 20-bit packed in 3 bytes, little-endian.
	S203LE = SND_PCM_FORMAT_S20_3LE,
	/// Signed 20-bit packed in 3 bytes, big-endian.
	S203BE = SND_PCM_FORMAT_S20_3BE,
	/// Unsigned 20-bit packed in 3 bytes, little-endian.
	U203LE = SND_PCM_FORMAT_U20_3LE,
	/// Unsigned 20-bit packed in 3 bytes, big-endian.
	U203BE = SND_PCM_FORMAT_U20_3BE,
	/// Signed 18-bit packed in 3 bytes, little-endian.
	S183LE = SND_PCM_FORMAT_S18_3LE,
	/// Signed 18-bit packed in 3 bytes, big-endian.
	S183BE = SND_PCM_FORMAT_S18_3BE,
	/// Unsigned 18-bit packed in 3 bytes, little-endian.
	U183LE = SND_PCM_FORMAT_U18_3LE,
	/// Unsigned 18-bit packed in 3 bytes, big-endian.
	U183BE = SND_PCM_FORMAT_U18_3BE,
	/// G.723 ADPCM at 24 kbit/s, 3 bits.
	G72324 = SND_PCM_FORMAT_G723_24,
	/// G.723 ADPCM at 24 kbit/s, 3 bits in 1 byte.
	G723241B = SND_PCM_FORMAT_G723_24_1B,
	/// G.723 ADPCM at 40 kbit/s, 5 bits.
	G72340 = SND_PCM_FORMAT_G723_40,
	/// G.723 ADPCM at 40 kbit/s, 5 bits in 1 byte.
	G723401B = SND_PCM_FORMAT_G723_40_1B,
	/// DSD, 8 one-bit samples in 1 byte.
	DSDU8 = SND_PCM_FORMAT_DSD_U8,
	/// DSD, 16 one-bit samples in 2 bytes, little-endian.
	DSDU16LE = SND_PCM_FORMAT_DSD_U16_LE,
	/// DSD, 32 one-bit samples in 4 bytes, little-endian.
	DSDU32LE = SND_PCM_FORMAT_DSD_U32_LE,
	/// DSD, 16 one-bit samples in 2 bytes, big-endian.
	DSDU16BE = SND_PCM_FORMAT_DSD_U16_BE,
	/// DSD, 32 one-bit samples in 4 bytes, big-endian.
	DSDU32BE = SND_PCM_FORMAT_DSD_U32_BE,
);

impl Format {
	/// The native-endian signed 16-bit format.
	pub const fn s16() -> Format {
		<i16 as IoFormat>::FORMAT
	}
	/// The native-endian unsigned 16-bit format.
	pub const fn u16() -> Format {
		<u16 as IoFormat>::FORMAT
	}
	/// The native-endian signed 32-bit format.
	pub const fn s32() -> Format {
		<i32 as IoFormat>::FORMAT
	}
	/// The native-endian unsigned 32-bit format.
	pub const fn u32() -> Format {
		<u32 as IoFormat>::FORMAT
	}
	/// The native-endian 32-bit float format.
	pub const fn float() -> Format {
		<f32 as IoFormat>::FORMAT
	}
	/// The native-endian 64-bit float format.
	pub const fn float64() -> Format {
		<f64 as IoFormat>::FORMAT
	}

	/// The native-endian signed 24-bit in 32 format.
	pub const fn s24() -> Format {
		if cfg!(target_endian = "little") {
			Format::S24LE
		} else {
			Format::S24BE
		}
	}

	/// The native-endian signed 24-bit packed in 3 bytes format.
	pub const fn s24_3() -> Format {
		if cfg!(target_endian = "little") {
			Format::S243LE
		} else {
			Format::S243BE
		}
	}

	/// The native-endian unsigned 24-bit in 32 format.
	pub const fn u24() -> Format {
		if cfg!(target_endian = "little") {
			Format::U24LE
		} else {
			Format::U24BE
		}
	}

	/// The native-endian unsigned 24-bit packed in 3 bytes format.
	pub const fn u24_3() -> Format {
		if cfg!(target_endian = "little") {
			Format::U243LE
		} else {
			Format::U243BE
		}
	}

	/// The native-endian signed 20-bit in 32 format.
	pub const fn s20() -> Format {
		if cfg!(target_endian = "little") {
			Format::S20LE
		} else {
			Format::S20BE
		}
	}

	/// The native-endian signed 20-bit packed in 3 bytes format.
	pub const fn s20_3() -> Format {
		if cfg!(target_endian = "little") {
			Format::S203LE
		} else {
			Format::S203BE
		}
	}

	/// The native-endian unsigned 20-bit in 32 format.
	pub const fn u20() -> Format {
		if cfg!(target_endian = "little") {
			Format::U20LE
		} else {
			Format::U20BE
		}
	}

	/// The native-endian unsigned 20-bit packed in 3 bytes format.
	pub const fn u20_3() -> Format {
		if cfg!(target_endian = "little") {
			Format::U203LE
		} else {
			Format::U203BE
		}
	}

	/// The native-endian signed 18-bit packed in 3 bytes format.
	pub const fn s18_3() -> Format {
		if cfg!(target_endian = "little") {
			Format::S183LE
		} else {
			Format::S183BE
		}
	}

	/// The native-endian unsigned 18-bit packed in 3 bytes format.
	pub const fn u18_3() -> Format {
		if cfg!(target_endian = "little") {
			Format::U183LE
		} else {
			Format::U183BE
		}
	}

	/// The native-endian 16-bit DSD format.
	pub const fn dsd_u16() -> Format {
		if cfg!(target_endian = "little") {
			Format::DSDU16LE
		} else {
			Format::DSDU16BE
		}
	}

	/// The native-endian 32-bit DSD format.
	pub const fn dsd_u32() -> Format {
		if cfg!(target_endian = "little") {
			Format::DSDU32LE
		} else {
			Format::DSDU32BE
		}
	}

	/// The native-endian IEC 958 subframe format.
	pub const fn iec958_subframe() -> Format {
		if cfg!(target_endian = "little") {
			Format::IEC958SubframeLE
		} else {
			Format::IEC958SubframeBE
		}
	}
}
/// Native Rust sample types whose bit patterns are valid PCM samples.
pub trait IoFormat: Copy + private::Sealed {
	/// The native-endian [`Format`] matching this type.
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

	/// Memory-mapped buffer, channels interleaved within each frame.
	MMapInterleaved = SND_PCM_ACCESS_MMAP_INTERLEAVED,
	/// Memory-mapped buffer, one area per channel.
	MMapNonInterleaved = SND_PCM_ACCESS_MMAP_NONINTERLEAVED,
	/// Memory-mapped buffer with a driver-specific layout.
	MMapComplex = SND_PCM_ACCESS_MMAP_COMPLEX,
	/// Read/write transfers with channels interleaved, as [`IO`] requires.
	RWInterleaved = SND_PCM_ACCESS_RW_INTERLEAVED,
	/// Read/write transfers with one buffer per channel.
	RWNonInterleaved = SND_PCM_ACCESS_RW_NONINTERLEAVED,
);

alsa_enum!(
	/// [SND_PCM_TSTAMP_TYPE_xxx](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m.html) constants
	TstampType, ALL_TSTAMP_TYPES[3],

	/// Wall-clock time, `CLOCK_REALTIME`.
	Gettimeofday = SND_PCM_TSTAMP_TYPE_GETTIMEOFDAY,
	/// `CLOCK_MONOTONIC`, which NTP slews.
	Monotonic = SND_PCM_TSTAMP_TYPE_MONOTONIC,
	/// `CLOCK_MONOTONIC_RAW`, free of NTP adjustment.
	MonotonicRaw = SND_PCM_TSTAMP_TYPE_MONOTONIC_RAW,
);

/// [snd_pcm_hw_params_t](http://www.alsa-project.org/alsa-doc/alsa-lib/group___p_c_m___h_w___params.html) wrapper
///
/// A space of hardware configurations for one [`PCM`]. Start from [`HwParams::any`], narrow it
/// with the setters, then install it with [`PCM::hw_params`]. Rates are in Hz, period and buffer
/// times in microseconds, and period and buffer sizes in frames.
///
/// Getters of a single value fail with `EINVAL` until the space holds one value for it.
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

	/// Start from every configuration the device supports.
	pub fn any(a: &'a PCM) -> Result<HwParams<'a>> {
		HwParams::new(a).and_then(|p| acheck!(snd_pcm_hw_params_any(a.0, p.0)).map(|_| p))
	}

	/// Whether ALSA may resample to reach a rate the hardware lacks.
	pub fn get_rate_resample(&self) -> Result<bool> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_rate_resample((self.1).0, self.0, &mut v)).map(|_| v != 0)
	}

	/// Allow or forbid ALSA resampling to reach a rate the hardware lacks.
	pub fn set_rate_resample(&self, resample: bool) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_rate_resample(
			(self.1).0,
			self.0,
			if resample { 1 } else { 0 }
		))
		.map(|_| ())
	}

	/// Restrict to the supported channel count nearest `v`, returning it.
	pub fn set_channels_near(&self, v: u32) -> Result<u32> {
		let mut r = v;
		acheck!(snd_pcm_hw_params_set_channels_near((self.1).0, self.0, &mut r)).map(|_| r)
	}

	/// Restrict to exactly `v` channels, failing if unsupported.
	pub fn set_channels(&self, v: u32) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_channels((self.1).0, self.0, v as c_uint)).map(|_| ())
	}

	/// The channel count.
	pub fn get_channels(&self) -> Result<u32> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_channels(self.0, &mut v)).map(|_| v)
	}

	/// The largest channel count in the space.
	pub fn get_channels_max(&self) -> Result<u32> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_channels_max(self.0, &mut v)).map(|_| v)
	}

	/// The smallest channel count in the space.
	pub fn get_channels_min(&self) -> Result<u32> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_channels_min(self.0, &mut v)).map(|_| v)
	}

	/// Check that the space allows `v` channels, without changing it.
	pub fn test_channels(&self, v: u32) -> Result<()> {
		acheck!(snd_pcm_hw_params_test_channels((self.1).0, self.0, v as c_uint)).map(|_| ())
	}

	/// Restrict to the supported rate nearest `v` Hz, returning it.
	pub fn set_rate_near(&self, v: u32, dir: ValueOr) -> Result<u32> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_rate_near(pcm, params, r, d))
		})
	}

	/// Restrict to a rate of `v` Hz, failing if unsupported; exact with [`ValueOr::Nearest`].
	pub fn set_rate(&self, v: u32, dir: ValueOr) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_rate(
			(self.1).0,
			self.0,
			v as c_uint,
			dir as c_int
		))
		.map(|_| ())
	}

	/// The rate in Hz.
	pub fn get_rate(&self) -> Result<u32> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_rate(self.0, &mut v, &mut d)).map(|_| v)
	}

	/// The highest rate in the space, in Hz.
	pub fn get_rate_max(&self) -> Result<u32> {
		let mut v = 0;
		// Note on the null ptr: if this ptr is not null, then the value behind it is replaced with
		// -1 if the suprenum is not in the set (i.e. it's an open range), 0 otherwise. This could
		// be returned along with the value, but it's safe to pass a null ptr in, in which case the
		// pointer is not dereferenced.
		acheck!(snd_pcm_hw_params_get_rate_max(self.0, &mut v, ptr::null_mut())).map(|_| v)
	}

	/// The lowest rate in the space, in Hz.
	pub fn get_rate_min(&self) -> Result<u32> {
		let mut v = 0;
		// Note on the null ptr: see get_rate_max but read +1 and infinum instead of -1 and
		// suprenum.
		acheck!(snd_pcm_hw_params_get_rate_min(self.0, &mut v, ptr::null_mut())).map(|_| v)
	}

	/// Check that the space allows `rate` Hz, without changing it.
	pub fn test_rate(&self, rate: u32) -> Result<()> {
		acheck!(snd_pcm_hw_params_test_rate((self.1).0, self.0, rate as c_uint, 0)).map(|_| ())
	}

	/// Restrict to the sample format `v`, failing if unsupported.
	pub fn set_format(&self, v: Format) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_format((self.1).0, self.0, v as c_int)).map(|_| ())
	}

	/// The sample format.
	pub fn get_format(&self) -> Result<Format> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_format(self.0, &mut v))
			.and_then(|_| Format::from_c_int(v, "snd_pcm_hw_params_get_format"))
	}

	/// Check that the space allows the sample format `v`, without changing it.
	pub fn test_format(&self, v: Format) -> Result<()> {
		acheck!(snd_pcm_hw_params_test_format((self.1).0, self.0, v as c_int)).map(|_| ())
	}

	/// Check that the space allows the access type `v`, without changing it.
	pub fn test_access(&self, v: Access) -> Result<()> {
		acheck!(snd_pcm_hw_params_test_access((self.1).0, self.0, v as c_uint)).map(|_| ())
	}

	/// Restrict to the access type `v`, failing if unsupported.
	pub fn set_access(&self, v: Access) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_access((self.1).0, self.0, v as c_uint)).map(|_| ())
	}

	/// The access type.
	pub fn get_access(&self) -> Result<Access> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_access(self.0, &mut v))
			.and_then(|_| Access::from_c_int(v as c_int, "snd_pcm_hw_params_get_access"))
	}

	/// Restrict to the supported period size nearest `v` frames, returning it.
	///
	/// The device signals readiness once per period.
	pub fn set_period_size_near(&self, v: UFrames, dir: ValueOr) -> Result<UFrames> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_period_size_near(pcm, params, r, d))
		})
	}

	/// Restrict to a period size of `v` frames, failing if unsupported; exact with
	/// [`ValueOr::Nearest`].
	pub fn set_period_size(&self, v: UFrames, dir: ValueOr) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_period_size((self.1).0, self.0, v, dir as c_int)).map(|_| ())
	}

	/// Restrict to the supported period time nearest `v` microseconds, returning it.
	pub fn set_period_time_near(&self, v: u32, dir: ValueOr) -> Result<u32> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_period_time_near(pcm, params, r, d))
		})
	}

	/// The period time in microseconds.
	pub fn get_period_time(&self) -> Result<u32> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_period_time(self.0, &mut v, &mut d)).map(|_| v)
	}
	/// The period size in frames.
	pub fn get_period_size(&self) -> Result<UFrames> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_period_size(self.0, &mut v, &mut d)).map(|_| v)
	}

	/// The smallest period size in the space, in frames.
	pub fn get_period_size_min(&self) -> Result<UFrames> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_period_size_min(self.0, &mut v, &mut d)).map(|_| v)
	}

	/// The largest period size in the space, in frames.
	pub fn get_period_size_max(&self) -> Result<UFrames> {
		let (mut v, mut d) = (0, 0);
		acheck!(snd_pcm_hw_params_get_period_size_max(self.0, &mut v, &mut d)).map(|_| v)
	}

	/// Restrict to the supported number of periods per buffer nearest `v`, returning it.
	pub fn set_periods_near(&self, v: u32, dir: ValueOr) -> Result<u32> {
		self.set_near_dir(v, dir, |pcm, params, r, d| {
			acheck!(snd_pcm_hw_params_set_periods_near(pcm, params, r, d))
		})
	}

	/// Restrict to `v` periods per buffer, failing if unsupported; exact with [`ValueOr::Nearest`].
	pub fn set_periods(&self, v: u32, dir: ValueOr) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_periods(
			(self.1).0,
			self.0,
			v as c_uint,
			dir as c_int
		))
		.map(|_| ())
	}
	/// Restrict to the supported buffer size nearest `v` frames, returning it.
	pub fn set_buffer_size_near(&self, v: UFrames) -> Result<UFrames> {
		let mut r = v;
		acheck!(snd_pcm_hw_params_set_buffer_size_near((self.1).0, self.0, &mut r)).map(|_| r)
	}

	/// Restrict to a buffer size of exactly `v` frames, failing if unsupported.
	pub fn set_buffer_size(&self, v: UFrames) -> Result<()> {
		acheck!(snd_pcm_hw_params_set_buffer_size((self.1).0, self.0, v)).map(|_| ())
	}

	/// Restrict to the supported buffer time nearest `v` microseconds, returning it.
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

	/// The buffer size in frames.
	pub fn get_buffer_size(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_buffer_size(self.0, &mut v)).map(|_| v)
	}

	/// The smallest buffer size in the space, in frames.
	pub fn get_buffer_size_min(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_hw_params_get_buffer_size_min(self.0, &mut v)).map(|_| v)
	}

	/// The largest buffer size in the space, in frames.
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
///
/// Software parameters for one [`PCM`]: read them with [`PCM::sw_params_current`], adjust them,
/// then install them with [`PCM::sw_params`]. Thresholds are in frames.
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

	/// Wake [`PCM::wait`] and poll only once at least `v` frames are ready.
	pub fn set_avail_min(&self, v: UFrames) -> Result<()> {
		acheck!(snd_pcm_sw_params_set_avail_min((self.1).0, self.0, v)).map(|_| ())
	}

	/// The frames that must be ready before [`PCM::wait`] and poll wake.
	pub fn get_avail_min(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_avail_min(self.0, &mut v)).map(|_| v)
	}

	/// The wrap point of ALSA's frame positions, a multiple of the buffer size.
	///
	/// Set the stop threshold to it to keep running through xruns.
	pub fn get_boundary(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_boundary(self.0, &mut v)).map(|_| v)
	}

	/// Start the stream on its own once `v` frames are buffered for playback, or requested by
	/// a read for capture.
	///
	/// A value above the buffer size leaves starting to [`PCM::start`].
	pub fn set_start_threshold(&self, v: UFrames) -> Result<()> {
		acheck!(snd_pcm_sw_params_set_start_threshold((self.1).0, self.0, v)).map(|_| ())
	}

	/// The frames that start the stream on their own.
	pub fn get_start_threshold(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_start_threshold(self.0, &mut v)).map(|_| v)
	}

	/// Stop with an xrun once `v` frames are available; the default is the buffer size.
	pub fn set_stop_threshold(&self, v: UFrames) -> Result<()> {
		acheck!(snd_pcm_sw_params_set_stop_threshold((self.1).0, self.0, v)).map(|_| ())
	}

	/// The available frames that stop the stream with an xrun.
	pub fn get_stop_threshold(&self) -> Result<UFrames> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_stop_threshold(self.0, &mut v)).map(|_| v)
	}

	/// Enable (`true`) or disable timestamps in [`PCM::status`].
	pub fn set_tstamp_mode(&self, v: bool) -> Result<()> {
		let z = if v {
			alsa::SND_PCM_TSTAMP_ENABLE
		} else {
			alsa::SND_PCM_TSTAMP_NONE
		};
		acheck!(snd_pcm_sw_params_set_tstamp_mode((self.1).0, self.0, z)).map(|_| ())
	}

	/// Whether [`PCM::status`] records timestamps.
	pub fn get_tstamp_mode(&self) -> Result<bool> {
		let mut v = 0;
		acheck!(snd_pcm_sw_params_get_tstamp_mode(self.0, &mut v)).map(|_| v != 0)
	}

	/// Choose the system clock for [`Status`] timestamps.
	pub fn set_tstamp_type(&self, v: TstampType) -> Result<()> {
		acheck!(snd_pcm_sw_params_set_tstamp_type((self.1).0, self.0, v as u32)).map(|_| ())
	}

	/// The system clock for [`Status`] timestamps.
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
	/// The DMA position, kept for applications written before audio timestamp types.
	Compat = SND_PCM_AUDIO_TSTAMP_TYPE_COMPAT,
	/// The DMA position, as the hardware pointer reports it.
	Default = SND_PCM_AUDIO_TSTAMP_TYPE_DEFAULT,
	/// The link's sample or wall-clock counter, reset when the stream starts.
	Link = SND_PCM_AUDIO_TSTAMP_TYPE_LINK,
	/// The link's sample or wall-clock counter, not reset when the stream starts.
	LinkAbsolute = SND_PCM_AUDIO_TSTAMP_TYPE_LINK_ABSOLUTE,
	/// The link time, estimated indirectly.
	LinkEstimated = SND_PCM_AUDIO_TSTAMP_TYPE_LINK_ESTIMATED,
	/// The link time, synchronized with the system time.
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

/// A PCM status snapshot from [`PCM::status`] or [`StatusBuilder::build`].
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
	/// The stream latency in frames when the snapshot was taken, as [`PCM::delay`] reports it.
	pub fn get_delay(&self) -> Frames {
		unsafe { crate::loaded().snd_pcm_status_get_delay(self.0) }
	}
	/// The frames ready to read or write when the snapshot was taken.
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
	/// Query with the default audio timestamp clock.
	pub fn new() -> Self {
		Self::default()
	}
	/// Request the audio timestamp from `clock`, including the driver's delay when
	/// `report_delay` is set.
	pub fn audio_htstamp_config(self, clock: AudioTstampType, report_delay: bool) -> Self {
		Self {
			clock: Some((clock, report_delay)),
		}
	}
	/// Snapshot `pcm`'s status.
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
	/// Borrow the stream for interleaved transfers of `S` samples.
	///
	/// Fails until [`PCM::hw_params`] installs a configuration, then with `EINVAL` unless the installed parameters use `S`'s [`IoFormat::FORMAT`],
	/// [`Access::RWInterleaved`] and at least one channel.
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
	/// Write whole frames of interleaved samples to a playback stream, returning the frames written.
	///
	/// Blocks until every frame is written unless the stream is nonblocking, which writes what
	/// fits and fails with `EAGAIN` when nothing does. Either mode can write fewer frames when a
	/// signal or an underrun interrupts it, so retry the rest. A partial frame or a capture stream
	/// fails with `EINVAL`; an underrun fails with `EPIPE`, which [`PCM::try_recover`] handles.
	pub fn writei(&self, samples: &[S]) -> Result<usize> {
		let frames = self.frames(samples.len(), Direction::Playback)?;
		acheck!(snd_pcm_writei(self.pcm.0, samples.as_ptr().cast(), frames)).map(|n| n as usize)
	}
	/// Read whole frames of interleaved samples from a capture stream, returning the frames read.
	///
	/// Blocks until `samples` is full unless the stream is nonblocking, which reads what is
	/// ready and fails with `EAGAIN` when nothing is. Either mode can read fewer frames when a
	/// signal or an overrun interrupts it, or after [`PCM::drain`], so use only the returned
	/// frames. A partial frame or a playback stream fails with `EINVAL`; an overrun fails with
	/// `EPIPE`, which [`PCM::try_recover`] handles.
	pub fn readi(&self, samples: &mut [S]) -> Result<usize> {
		let frames = self.frames(samples.len(), Direction::Capture)?;
		acheck!(snd_pcm_readi(self.pcm.0, samples.as_mut_ptr().cast(), frames)).map(|n| n as usize)
	}
}

#[cfg(test)]
mod test;
