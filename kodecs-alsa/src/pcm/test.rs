use super::*;

#[test]
fn unknown_state() {
	assert_eq!(
		State::from_c_int(State::Running as c_int, "state").unwrap(),
		State::Running
	);
	assert!(matches!(
		State::from_c_int(1_000, "snd_pcm_state"),
		Err(Error::Alsa("snd_pcm_state", libc::ENOTSUP))
	));
}

#[test]
fn unknown_stream() {
	assert_eq!(
		direction_from_c(alsa::SND_PCM_STREAM_CAPTURE).unwrap(),
		Direction::Capture
	);
	assert_eq!(
		direction_from_c(alsa::SND_PCM_STREAM_PLAYBACK).unwrap(),
		Direction::Playback
	);
	assert!(matches!(
		direction_from_c(1_000),
		Err(Error::Alsa("snd_pcm_info_get_stream", libc::ENOTSUP))
	));
}

#[test]
fn revents_retain_unknown_bits() {
	// 0x4000 is no `POLL*` constant `poll::Flags` names, and 0x8000 sets the sign bit.
	for unknown in [0x4000, 0x8000] {
		let flags = revents_flags(unknown | libc::POLLIN as c_ushort);
		assert!(flags.contains(poll::Flags::IN));
		assert_eq!(flags.bits() as c_ushort, unknown | libc::POLLIN as c_ushort);
	}
}
