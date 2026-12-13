//! Card control handles and PCM device indices.
use super::{Card, Direction, error::*, pcm::Info};
use crate::alsa;
use libc::c_int;
use std::{
	ffi::{CStr, CString},
	ptr,
};

/// [snd_ctl_pcm_next_device](https://www.alsa-project.org/alsa-doc/alsa-lib/control_8c.html#accbb0be6e5ca7361ffec0ea304ed1b05) wrapper.
///
/// Iterate over a card's PCM device indices, the `D` in `hw:C,D`.
#[derive(Debug)]
pub struct DeviceIter<'a>(&'a Ctl, Option<c_int>);

impl<'a> DeviceIter<'a> {
	/// Start before the card's first PCM device.
	pub fn new(ctl: &'a Ctl) -> DeviceIter<'a> {
		DeviceIter(ctl, Some(-1))
	}
}

impl<'a> Iterator for DeviceIter<'a> {
	type Item = Result<c_int>;

	fn next(&mut self) -> Option<Self::Item> {
		let mut device = self.1.take()?;
		match acheck!(snd_ctl_pcm_next_device(self.0.0, &mut device)) {
			Ok(_) if device == -1 => None,
			Ok(_) => {
				self.1 = Some(device);
				Some(Ok(device))
			}
			Err(e) => Some(Err(e)),
		}
	}
}

/// [snd_ctl_t](http://www.alsa-project.org/alsa-doc/alsa-lib/group___control.html) wrapper
#[derive(Debug)]
pub struct Ctl(*mut alsa::snd_ctl_t);

unsafe impl Send for Ctl {}

impl Ctl {
	/// Open a control handle by name, such as `c"hw:0"`.
	///
	/// With `nonblock`, operations that would wait fail with `EAGAIN` instead. ALSA's async
	/// (signal) mode is not supported.
	pub fn open(c: &CStr, nonblock: bool) -> Result<Ctl> {
		let mut r = ptr::null_mut();
		let flags = if nonblock { alsa::SND_CTL_NONBLOCK as c_int } else { 0 };
		acheck!(snd_ctl_open(&mut r, c.as_ptr(), flags)).map(|_| Ctl(r))
	}

	/// Open the control handle for `c`, as `hw:<index>`.
	pub fn from_card(c: &Card, nonblock: bool) -> Result<Ctl> {
		let s = std::format!("hw:{}", c.get_index());
		Ctl::open(&CString::new(s).unwrap(), nonblock)
	}

	/// Describe one subdevice of a PCM device on this card in the given direction.
	///
	/// Fails with `ENOENT` when the device has no stream in that direction, and `ENXIO` when the
	/// device or subdevice does not exist.
	pub fn pcm_info(&self, device: u32, subdevice: u32, direction: Direction) -> Result<Info> {
		Info::new().and_then(|mut info| {
			info.set_device(device);
			info.set_subdevice(subdevice);
			info.set_stream(direction);
			acheck!(snd_ctl_pcm_info(self.0, info.0)).map(|_| info)
		})
	}
}

impl Drop for Ctl {
	fn drop(&mut self) {
		unsafe { crate::loaded().snd_ctl_close(self.0) };
	}
}
