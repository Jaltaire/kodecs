use super::*;

#[test]
fn errno_negates_errors() {
	assert_eq!(errno(-libc::EINVAL), libc::EINVAL);
	assert_eq!(errno(-1 as libc::c_long), 1);
}

#[test]
fn errno_min_does_not_overflow() {
	assert_eq!(errno(i32::MIN), libc::ERANGE);
	assert_eq!(errno(libc::c_long::MIN), libc::ERANGE);
}

#[test]
fn errno_wide_frames_error_is_not_truncated() {
	// `-4_294_967_295` truncates to `1` (EPERM) when cast to `c_int`.
	let wide = -i64::from(u32::MAX);
	assert_eq!(errno(wide), libc::ERANGE);
}

#[test]
fn from_code_min() {
	assert!(matches!(
		from_code("snd_pcm_test", i32::MIN),
		Err(Error::Alsa("snd_pcm_test", libc::ERANGE))
	));
	assert_eq!(from_code("snd_pcm_test", 3).unwrap(), 3);
	assert!(matches!(
		from_code("snd_pcm_test", -libc::EPIPE),
		Err(Error::Alsa("snd_pcm_test", libc::EPIPE))
	));
}
