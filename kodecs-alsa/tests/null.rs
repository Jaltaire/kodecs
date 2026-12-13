//! Drives libasound's `null` PCM through the public API.
//! This binary owns its process, so selecting the library here conflicts with no other test.
#![cfg(target_os = "linux")]

use kodecs_alsa::pcm::*;

#[test]
#[cfg_attr(miri, ignore = "loads libasound, which Miri cannot run")]
fn null_pcm() {
	use kodecs_alsa::{Direction, ValueOr, device_name::HintIter, poll, poll::Descriptors};
	use std::time::Duration;
	fn monotonic() -> Duration {
		let mut now = unsafe { std::mem::zeroed() };
		assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) }, 0);
		Duration::new(now.tv_sec.try_into().unwrap(), now.tv_nsec.try_into().unwrap())
	}
	let path = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
	// SAFETY: the dev shell's `KODECS_LIBASOUND` is the alsa-lib this crate's bindings target.
	unsafe { kodecs_alsa::load_from(path) }.unwrap();
	for direction in [Direction::Playback, Direction::Capture] {
		let mut pcm = PCM::open(c"null", direction, false).unwrap();
		let hw = HwParams::any(&pcm).unwrap();
		hw.set_access(Access::RWInterleaved).unwrap();
		hw.set_format(Format::s16()).unwrap();
		hw.set_channels(2).unwrap();
		hw.set_rate(48_000, ValueOr::Nearest).unwrap();
		hw.set_period_size(64, ValueOr::Nearest).unwrap();
		hw.set_buffer_size(256).unwrap();
		pcm.hw_params(&hw).unwrap();
		drop(hw);
		let sw = pcm.sw_params_current().unwrap();
		sw.set_tstamp_mode(true).unwrap();
		sw.set_tstamp_type(TstampType::Monotonic).unwrap();
		sw.set_avail_min(64).unwrap();
		pcm.sw_params(&sw).unwrap();
		drop(sw);
		pcm.prepare().unwrap();
		assert!(pcm.io_checked::<f32>().is_err());
		pcm.start().unwrap();
		let mut descriptors = pcm.get().unwrap();
		poll::poll(&mut descriptors, 0).unwrap();
		pcm.revents(&mut descriptors).unwrap();
		let mut samples = [1_i16; 128];
		let io = pcm.io_checked::<i16>().unwrap();
		match direction {
			Direction::Playback => {
				assert!(io.writei(&samples[..127]).is_err());
				assert_eq!(io.writei(&samples).unwrap(), 64);
			}
			Direction::Capture => assert_eq!(io.readi(&mut samples).unwrap(), 64),
		}
		let before = monotonic();
		let status = StatusBuilder::new()
			.audio_htstamp_config(AudioTstampType::Compat, false)
			.build(&pcm)
			.unwrap();
		assert_eq!(status.get_state().unwrap(), State::Running);
		assert_eq!(pcm.state().unwrap(), State::Running);
		let after = monotonic();
		let now = status.get_htstamp();
		assert!(now.tv_nsec < 1_000_000_000);
		assert!((before..=after).contains(&Duration::new(now.tv_sec.try_into().unwrap(), now.tv_nsec)));
		let trigger = status.get_trigger_htstamp();
		assert!(trigger.tv_nsec < 1_000_000_000 && trigger <= now);
		assert_eq!(status.get_audio_htstamp(), Timestamp { tv_sec: 0, tv_nsec: 0 });
		pcm.drop().unwrap();
	}
	assert!(
		HintIter::new(None, c"pcm")
			.unwrap()
			.any(|hint| hint.name.as_deref() == Some("null"))
	);
}
