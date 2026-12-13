use libc::{_IO, _IOR, _IOW, _IOWR};

use crate::sys::*;

/// An ioctl request code, the type [`libc::ioctl`] takes (`c_ulong`, or
/// `c_int` on musl).
#[expect(non_camel_case_types, reason = "mirrors the kernel's `_IOC_TYPE`")]
pub type _IOC_TYPE = libc::Ioctl;

// libc's `_IO*` follow each architecture's `asm/ioctl.h`, whose direction
// bits and size width differ on mips, powerpc, and sparc.
const V: u32 = b'V' as u32;

pub const VIDIOC_QUERYCAP: _IOC_TYPE = _IOR::<v4l2_capability>(V, 0);
pub const VIDIOC_RESERVED: _IOC_TYPE = _IO(V, 1);
pub const VIDIOC_ENUM_FMT: _IOC_TYPE = _IOWR::<v4l2_fmtdesc>(V, 2);
pub const VIDIOC_G_FMT: _IOC_TYPE = _IOWR::<v4l2_format>(V, 4);
pub const VIDIOC_S_FMT: _IOC_TYPE = _IOWR::<v4l2_format>(V, 5);
pub const VIDIOC_REQBUFS: _IOC_TYPE = _IOWR::<v4l2_requestbuffers>(V, 8);
pub const VIDIOC_QUERYBUF: _IOC_TYPE = _IOWR::<v4l2_buffer>(V, 9);
pub const VIDIOC_G_FBUF: _IOC_TYPE = _IOR::<v4l2_framebuffer>(V, 10);
pub const VIDIOC_S_FBUF: _IOC_TYPE = _IOW::<v4l2_framebuffer>(V, 11);
pub const VIDIOC_OVERLAY: _IOC_TYPE = _IOW::<std::os::raw::c_int>(V, 14);
pub const VIDIOC_QBUF: _IOC_TYPE = _IOWR::<v4l2_buffer>(V, 15);
pub const VIDIOC_EXPBUF: _IOC_TYPE = _IOWR::<v4l2_exportbuffer>(V, 16);
pub const VIDIOC_DQBUF: _IOC_TYPE = _IOWR::<v4l2_buffer>(V, 17);
pub const VIDIOC_STREAMON: _IOC_TYPE = _IOW::<std::os::raw::c_int>(V, 18);
pub const VIDIOC_STREAMOFF: _IOC_TYPE = _IOW::<std::os::raw::c_int>(V, 19);
pub const VIDIOC_G_PARM: _IOC_TYPE = _IOWR::<v4l2_streamparm>(V, 21);
pub const VIDIOC_S_PARM: _IOC_TYPE = _IOWR::<v4l2_streamparm>(V, 22);
pub const VIDIOC_G_STD: _IOC_TYPE = _IOR::<v4l2_std_id>(V, 23);
pub const VIDIOC_S_STD: _IOC_TYPE = _IOW::<v4l2_std_id>(V, 24);
pub const VIDIOC_ENUMSTD: _IOC_TYPE = _IOWR::<v4l2_standard>(V, 25);
pub const VIDIOC_ENUMINPUT: _IOC_TYPE = _IOWR::<v4l2_input>(V, 26);
pub const VIDIOC_G_CTRL: _IOC_TYPE = _IOWR::<v4l2_control>(V, 27);
pub const VIDIOC_S_CTRL: _IOC_TYPE = _IOWR::<v4l2_control>(V, 28);
pub const VIDIOC_G_TUNER: _IOC_TYPE = _IOWR::<v4l2_tuner>(V, 29);
pub const VIDIOC_S_TUNER: _IOC_TYPE = _IOW::<v4l2_tuner>(V, 30);
pub const VIDIOC_G_AUDIO: _IOC_TYPE = _IOR::<v4l2_audio>(V, 33);
pub const VIDIOC_S_AUDIO: _IOC_TYPE = _IOW::<v4l2_audio>(V, 34);
pub const VIDIOC_QUERYCTRL: _IOC_TYPE = _IOWR::<v4l2_queryctrl>(V, 36);
pub const VIDIOC_QUERYMENU: _IOC_TYPE = _IOWR::<v4l2_querymenu>(V, 37);
pub const VIDIOC_G_INPUT: _IOC_TYPE = _IOR::<std::os::raw::c_int>(V, 38);
pub const VIDIOC_S_INPUT: _IOC_TYPE = _IOWR::<std::os::raw::c_int>(V, 39);
pub const VIDIOC_G_EDID: _IOC_TYPE = _IOWR::<v4l2_edid>(V, 40);
pub const VIDIOC_S_EDID: _IOC_TYPE = _IOWR::<v4l2_edid>(V, 41);
pub const VIDIOC_G_OUTPUT: _IOC_TYPE = _IOR::<std::os::raw::c_int>(V, 46);
pub const VIDIOC_S_OUTPUT: _IOC_TYPE = _IOWR::<std::os::raw::c_int>(V, 47);
pub const VIDIOC_ENUMOUTPUT: _IOC_TYPE = _IOWR::<v4l2_output>(V, 48);
pub const VIDIOC_G_AUDOUT: _IOC_TYPE = _IOR::<v4l2_audioout>(V, 49);
pub const VIDIOC_S_AUDOUT: _IOC_TYPE = _IOW::<v4l2_audioout>(V, 50);
pub const VIDIOC_G_MODULATOR: _IOC_TYPE = _IOWR::<v4l2_modulator>(V, 54);
pub const VIDIOC_S_MODULATOR: _IOC_TYPE = _IOW::<v4l2_modulator>(V, 55);
pub const VIDIOC_G_FREQUENCY: _IOC_TYPE = _IOWR::<v4l2_frequency>(V, 56);
pub const VIDIOC_S_FREQUENCY: _IOC_TYPE = _IOW::<v4l2_frequency>(V, 57);
pub const VIDIOC_CROPCAP: _IOC_TYPE = _IOWR::<v4l2_cropcap>(V, 58);
pub const VIDIOC_G_CROP: _IOC_TYPE = _IOWR::<v4l2_crop>(V, 59);
pub const VIDIOC_S_CROP: _IOC_TYPE = _IOW::<v4l2_crop>(V, 60);
pub const VIDIOC_G_JPEGCOMP: _IOC_TYPE = _IOR::<v4l2_jpegcompression>(V, 61);
pub const VIDIOC_S_JPEGCOMP: _IOC_TYPE = _IOW::<v4l2_jpegcompression>(V, 62);
pub const VIDIOC_QUERYSTD: _IOC_TYPE = _IOR::<v4l2_std_id>(V, 63);
pub const VIDIOC_TRY_FMT: _IOC_TYPE = _IOWR::<v4l2_format>(V, 64);
pub const VIDIOC_ENUMAUDIO: _IOC_TYPE = _IOWR::<v4l2_audio>(V, 65);
pub const VIDIOC_ENUMAUDOUT: _IOC_TYPE = _IOWR::<v4l2_audioout>(V, 66);
pub const VIDIOC_G_PRIORITY: _IOC_TYPE = _IOR::<std::os::raw::c_int>(V, 67);
pub const VIDIOC_S_PRIORITY: _IOC_TYPE = _IOW::<std::os::raw::c_int>(V, 68);
pub const VIDIOC_G_SLICED_VBI_CAP: _IOC_TYPE = _IOWR::<v4l2_sliced_vbi_cap>(V, 69);
pub const VIDIOC_LOG_STATUS: _IOC_TYPE = _IO(V, 70);
pub const VIDIOC_G_EXT_CTRLS: _IOC_TYPE = _IOWR::<v4l2_ext_controls>(V, 71);
pub const VIDIOC_S_EXT_CTRLS: _IOC_TYPE = _IOWR::<v4l2_ext_controls>(V, 72);
pub const VIDIOC_TRY_EXT_CTRLS: _IOC_TYPE = _IOWR::<v4l2_ext_controls>(V, 73);
pub const VIDIOC_ENUM_FRAMESIZES: _IOC_TYPE = _IOWR::<v4l2_frmsizeenum>(V, 74);
pub const VIDIOC_ENUM_FRAMEINTERVALS: _IOC_TYPE = _IOWR::<v4l2_frmivalenum>(V, 75);
pub const VIDIOC_G_ENC_INDEX: _IOC_TYPE = _IOR::<v4l2_enc_idx>(V, 76);
pub const VIDIOC_ENCODER_CMD: _IOC_TYPE = _IOWR::<v4l2_encoder_cmd>(V, 77);
pub const VIDIOC_TRY_ENCODER_CMD: _IOC_TYPE = _IOWR::<v4l2_encoder_cmd>(V, 78);
pub const VIDIOC_DBG_S_REGISTER: _IOC_TYPE = _IOW::<v4l2_dbg_register>(V, 79);
pub const VIDIOC_DBG_G_REGISTER: _IOC_TYPE = _IOWR::<v4l2_dbg_register>(V, 80);
pub const VIDIOC_S_HW_FREQ_SEEK: _IOC_TYPE = _IOW::<v4l2_hw_freq_seek>(V, 82);
pub const VIDIOC_S_DV_TIMINGS: _IOC_TYPE = _IOWR::<v4l2_dv_timings>(V, 87);
pub const VIDIOC_G_DV_TIMINGS: _IOC_TYPE = _IOWR::<v4l2_dv_timings>(V, 88);
pub const VIDIOC_DQEVENT: _IOC_TYPE = _IOR::<v4l2_event>(V, 89);
pub const VIDIOC_SUBSCRIBE_EVENT: _IOC_TYPE = _IOW::<v4l2_event_subscription>(V, 90);
pub const VIDIOC_UNSUBSCRIBE_EVENT: _IOC_TYPE = _IOW::<v4l2_event_subscription>(V, 91);
pub const VIDIOC_CREATE_BUFS: _IOC_TYPE = _IOWR::<v4l2_create_buffers>(V, 92);
pub const VIDIOC_PREPARE_BUF: _IOC_TYPE = _IOWR::<v4l2_buffer>(V, 93);
pub const VIDIOC_G_SELECTION: _IOC_TYPE = _IOWR::<v4l2_selection>(V, 94);
pub const VIDIOC_S_SELECTION: _IOC_TYPE = _IOWR::<v4l2_selection>(V, 95);
pub const VIDIOC_DECODER_CMD: _IOC_TYPE = _IOWR::<v4l2_decoder_cmd>(V, 96);
pub const VIDIOC_TRY_DECODER_CMD: _IOC_TYPE = _IOWR::<v4l2_decoder_cmd>(V, 97);
pub const VIDIOC_ENUM_DV_TIMINGS: _IOC_TYPE = _IOWR::<v4l2_enum_dv_timings>(V, 98);
pub const VIDIOC_QUERY_DV_TIMINGS: _IOC_TYPE = _IOR::<v4l2_dv_timings>(V, 99);
pub const VIDIOC_DV_TIMINGS_CAP: _IOC_TYPE = _IOWR::<v4l2_dv_timings_cap>(V, 100);
pub const VIDIOC_ENUM_FREQ_BANDS: _IOC_TYPE = _IOWR::<v4l2_frequency_band>(V, 101);
pub const VIDIOC_DBG_G_CHIP_INFO: _IOC_TYPE = _IOWR::<v4l2_dbg_chip_info>(V, 102);
pub const VIDIOC_QUERY_EXT_CTRL: _IOC_TYPE = _IOWR::<v4l2_query_ext_ctrl>(V, 103);
pub const VIDIOC_REMOVE_BUFS: _IOC_TYPE = _IOWR::<v4l2_remove_buffers>(V, 104);

#[cfg(test)]
mod tests {
	use super::*;

	/// The values `videodev2.h` expands to under `asm-generic/ioctl.h`. A
	/// wrong code is `ENOTTY` at runtime on whichever board reaches it first,
	/// so the shifts, the direction bits, and the generated struct sizes are
	/// pinned here. The codes are `c_ulong` (`c_int` on musl), so compare as
	/// `u32`.
	#[test]
	#[cfg(not(any(
		target_arch = "mips",
		target_arch = "mips64",
		target_arch = "powerpc",
		target_arch = "powerpc64",
		target_arch = "sparc",
		target_arch = "sparc64",
	)))]
	fn codes_match_the_header() {
		assert_eq!(VIDIOC_RESERVED as u32, 0x0000_5601);
		assert_eq!(VIDIOC_QUERYCAP as u32, 0x8068_5600);
		// `v4l2_window` drops pointer padding: a 208-byte format shrinks to 204.
		#[cfg(target_pointer_width = "64")]
		assert_eq!(VIDIOC_S_FMT as u32, 0xc0d0_5605);
		#[cfg(target_pointer_width = "32")]
		assert_eq!(VIDIOC_S_FMT as u32, 0xc0cc_5605);
		assert_eq!(VIDIOC_STREAMON as u32, 0x4004_5612);
		// `timespec` shrinks 16 -> 8 on ILP32 and `value64` blocks to the ABI's
		// `u64` alignment: a 136-byte event becomes 128 (align 8, e.g. arm) or
		// 120 (align 4, e.g. x86).
		#[cfg(target_pointer_width = "64")]
		assert_eq!(VIDIOC_DQEVENT as u32, 0x8088_5659);
		#[cfg(all(target_pointer_width = "32", target_arch = "x86"))]
		assert_eq!(VIDIOC_DQEVENT as u32, 0x8078_5659);
		#[cfg(all(target_pointer_width = "32", not(target_arch = "x86")))]
		assert_eq!(VIDIOC_DQEVENT as u32, 0x8080_5659);
		assert_eq!(VIDIOC_SUBSCRIBE_EVENT as u32, 0x4020_565a);
		assert_eq!(VIDIOC_G_SELECTION as u32, 0xc040_565e);
		assert_eq!(VIDIOC_DECODER_CMD as u32, 0xc048_5660);
	}

	/// These architectures' `asm/ioctl.h` uses three direction bits (none 1,
	/// read 2, write 4) over a 13-bit size.
	#[test]
	#[cfg(any(
		target_arch = "mips",
		target_arch = "mips64",
		target_arch = "powerpc",
		target_arch = "powerpc64",
		target_arch = "sparc",
		target_arch = "sparc64",
	))]
	fn codes_match_the_header() {
		assert_eq!(VIDIOC_RESERVED as u32, 0x2000_5601);
		assert_eq!(VIDIOC_QUERYCAP as u32, 0x4068_5600);
		assert_eq!(VIDIOC_STREAMON as u32, 0x8004_5612);
		assert_eq!(VIDIOC_G_SELECTION as u32, 0xc040_565e);
	}
}
