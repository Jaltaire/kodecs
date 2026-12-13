use std::{
	ptr::NonNull,
	sync::{Arc, Mutex},
};

use cudarc::driver::CudaContext;

use super::*;
use crate::{
	safe::mock,
	sys::nvEncodeAPI::{NVENCSTATUS, NV_ENC_INPUT_RESOURCE_TYPE},
	sys::nvEncodeAPI::{
		NV_ENC_BUFFER_FORMAT, NV_ENC_CODEC_H264_GUID, NV_ENC_CONFIG, NV_ENC_PRESET_P1_GUID, NV_ENC_PRESET_P7_GUID,
		NV_ENC_TUNING_INFO,
	},
	EncoderInitParams,
};

type Events = Arc<Mutex<Vec<&'static str>>>;

#[derive(Debug)]
struct Resource(&'static str, Events);

impl Drop for Resource {
	fn drop(&mut self) {
		self.1.lock().unwrap().push(self.0);
	}
}

#[derive(Debug)]
struct FakeDriver {
	events: Events,
	fail: bool,
}

impl CompletionDriver for FakeDriver {
	type Input = Resource;
	type Output = Resource;

	fn wait(&self, _: &mut Self::Output) -> Result<(Vec<u8>, NV_ENC_PIC_TYPE), EncodeError> {
		self.events.lock().unwrap().push("wait");
		if self.fail {
			return Err(EncodeError::new(ErrorKind::InvalidParam, None));
		}
		Ok((vec![1, 2, 3], NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_P))
	}

	fn abandon(&self, input: Resource, output: Resource) {
		self.events.lock().unwrap().push("abandon");
		std::mem::forget((input, output));
	}
}

fn pending(events: &Events, fail: bool) -> Pending<FakeDriver> {
	let driver = FakeDriver {
		events: events.clone(),
		fail,
	};
	Pending::new(
		driver,
		Resource("input", events.clone()),
		Resource("output", events.clone()),
	)
}

#[test]
fn delayed_completion_retains_resources_until_wait() {
	let events = Events::default();
	let (data, picture_type, input, output) = pending(&events, false).finish().unwrap();
	assert_eq!(picture_type, NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_P);
	assert_eq!(data, [1, 2, 3]);
	assert_eq!(*events.lock().unwrap(), ["wait"]);
	drop((input, output));
	assert_eq!(*events.lock().unwrap(), ["wait", "input", "output"]);
}

#[test]
fn cancellation_completes_before_releasing_resources() {
	let events = Events::default();
	drop(pending(&events, false));
	assert_eq!(*events.lock().unwrap(), ["wait", "input", "output"]);
}

fn rate_config(bitrate: u32, vbv: u32) -> NV_ENC_CONFIG {
	let mut config = NV_ENC_CONFIG::default();
	config.rcParams.averageBitRate = bitrate;
	config.rcParams.vbvBufferSize = vbv;
	config.rcParams.vbvInitialDelay = vbv;
	config
}

/// The (average, VBV size, VBV delay) a reconfigure submitted.
fn submitted(params: &NV_ENC_RECONFIGURE_PARAMS) -> (u32, u32, u32) {
	let rc = unsafe { &(*params.reInitEncodeParams.encodeConfig).rcParams };
	(rc.averageBitRate, rc.vbvBufferSize, rc.vbvInitialDelay)
}

fn rates(config: &NV_ENC_CONFIG) -> (u32, u32, u32) {
	let rc = &config.rcParams;
	(rc.averageBitRate, rc.vbvBufferSize, rc.vbvInitialDelay)
}

/// The config a successful retune of `config` to `bitrate` submitted.
fn retuned(init: &NV_ENC_INITIALIZE_PARAMS, config: &NV_ENC_CONFIG, bitrate: u32) -> NV_ENC_CONFIG {
	let mut submitted = None;
	retune(init, config, bitrate, |params| {
		submitted = Some(unsafe { *params.reInitEncodeParams.encodeConfig });
		Ok(())
	})
	.unwrap();
	submitted.expect("retune submitted nothing")
}

#[test]
fn retune_submits_the_session_params_with_scaled_rates() {
	let init = NV_ENC_INITIALIZE_PARAMS {
		encodeWidth: 1280,
		..Default::default()
	};
	let config = rate_config(1_000_000, 100_000);

	let error = retune(&init, &config, 500_000, |params| {
		assert_eq!(submitted(params), (500_000, 50_000, 50_000));
		assert_eq!(params.reInitEncodeParams.encodeWidth, 1280);
		Err(EncodeError::new(ErrorKind::UnsupportedParam, None))
	})
	.expect_err("the driver rejected the change");
	assert_eq!(error.kind(), ErrorKind::UnsupportedParam);
	assert_eq!(
		rates(&retuned(&init, &config, 2_000_000)),
		(2_000_000, 200_000, 200_000)
	);
}

/// A VBR config moves its peak, and the average, if any, and the VBV keep
/// their share of it. A CBR config moves its average, whatever its peak.
#[test]
fn peak_is_the_rate_a_vbr_session_moves() {
	let init = NV_ENC_INITIALIZE_PARAMS::default();
	let peak = |average: u32| {
		let mut config = rate_config(average, 133_333);
		config.rcParams.rateControlMode = NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_VBR;
		config.rcParams.maxBitRate = 4_000_000;
		config
	};
	let held = |config: NV_ENC_CONFIG| (config.rcParams.maxBitRate, rates(&config));

	// Constant quality: no average, only the peak.
	assert_eq!(
		held(retuned(&init, &peak(0), 2_000_000)),
		(2_000_000, (0, 66_666, 66_666))
	);
	assert_eq!(
		held(retuned(&init, &peak(3_000_000), 2_000_000)),
		(2_000_000, (1_500_000, 66_666, 66_666))
	);

	// CBR ignores the peak, so the average is what moves, to the rate asked.
	let mut config = peak(2_000_000);
	config.rcParams.rateControlMode = NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_CBR;
	assert_eq!(
		held(retuned(&init, &config, 1_000_000)),
		(4_000_000, (1_000_000, 66_666, 66_666))
	);
}

#[test]
fn rate_that_zeroes_a_nonzero_vbv_is_refused_before_the_driver() {
	let init = NV_ENC_INITIALIZE_PARAMS::default();
	let config = rate_config(1_000, 1);
	let error = retune(&init, &config, 1, |_| panic!("submitted a zero VBV")).expect_err("the scaled VBV is zero");
	assert_eq!(error.kind(), ErrorKind::InvalidParam);
}

#[test]
fn invalid_rate_change_is_refused_before_the_driver() {
	let init = NV_ENC_INITIALIZE_PARAMS::default();
	let config = rate_config(1, u32::MAX);
	for bitrate in [0, 2] {
		let error =
			retune(&init, &config, bitrate, |_| panic!("submitted an invalid rate")).expect_err("the rate is invalid");
		assert_eq!(error.kind(), ErrorKind::InvalidParam);
	}
}

/// Retunes scale from the rates the session started with, so a round trip
/// lands back on them exactly instead of drifting by truncation each call.
#[test]
fn reconfigure_round_trips_without_drift() {
	let mut session = mock::session(rate_config(1_000_000, 100_000));
	for bitrate in [333_333, 1_000_000, 333_333, 1_000_000] {
		session.reconfigure(bitrate).unwrap();
	}
	let submitted = mock::driver(|driver| std::mem::take(&mut driver.reconfigured));
	let rates: Vec<_> = submitted
		.iter()
		.map(|rc| (rc.averageBitRate, rc.vbvBufferSize, rc.vbvInitialDelay))
		.collect();
	let low = (333_333, 33_333, 33_333);
	let high = (1_000_000, 100_000, 100_000);
	assert_eq!(rates, [low, high, low, high]);
}

/// Even two buffers from the same encoder are foreign to a different session.
#[test]
fn foreign_buffers_never_reach_the_driver() {
	let mut frame = [0u8; 12];
	let mut session = mock::session(NV_ENC_CONFIG::default());
	let other = mock::session(NV_ENC_CONFIG::default());
	mock::driver(|driver| driver.input = Some((NonNull::from(&mut frame).cast(), 4)));
	for (foreign_input, foreign_output) in [(true, false), (false, true), (true, true)] {
		let input = if foreign_input { &other } else { &session };
		let output = if foreign_output { &other } else { &session };
		let input = input.create_input_buffer().unwrap();
		let output = output.create_output_bitstream().unwrap();
		let rejected = session
			.encode_picture(input, output, EncodePictureParams::default())
			.expect_err("submitted another session's buffer");
		assert_eq!(rejected.error.kind(), ErrorKind::InvalidParam);
	}
	assert!(mock::driver(|driver| !driver.calls.contains(&"encode")));
}

/// A picture the driver accepted but holds for more input keeps both buffers
/// in the session, untouched, until the driver accepts end of stream.
#[test]
fn need_more_input_holds_buffers_until_end_of_stream() {
	let mut frame = [0u8; 12];
	for eos in [true, false] {
		let mut session = mock::session(rate_config(1_000_000, 100_000));
		let encoder = mock::encoder_of(&session);
		mock::driver(|driver| driver.input = Some((NonNull::from(&mut frame).cast(), 4)));
		let input = session.create_input_buffer().unwrap();
		let output = session.create_output_bitstream().unwrap();
		mock::driver(|driver| {
			driver.calls.clear();
			driver.encode.push_back(NVENCSTATUS::NV_ENC_ERR_NEED_MORE_INPUT);
		});

		let submission = session
			.encode_picture(input, output, EncodePictureParams::default())
			.expect("the driver accepted the picture");
		assert!(submission.is_none(), "a held picture has no output to wait for");
		assert_eq!(mock::driver(|driver| std::mem::take(&mut driver.calls)), ["encode"]);

		// Its output can never be returned in order, so nothing may follow it.
		let refused = session
			.encode_picture(
				session.create_input_buffer().unwrap(),
				session.create_output_bitstream().unwrap(),
				EncodePictureParams::default(),
			)
			.expect_err("a picture after a held one was submitted");
		assert_eq!(refused.error.kind(), ErrorKind::InvalidCall);
		drop(refused);
		assert!(!mock::driver(|driver| std::mem::take(&mut driver.calls)).contains(&"encode"));

		// Explicitly or on drop.
		match eos {
			true => drop(session.end_of_stream().map_err(|(error, _)| error).unwrap()),
			false => drop(session),
		}
		assert_eq!(
			mock::driver(|driver| driver.calls.clone()),
			["eos", "destroy_input", "destroy_output", "destroy_encoder"]
		);
		assert!(encoder.upgrade().is_none(), "held buffers kept the encoder alive");
	}
}

/// Without an accepted end of stream nothing proves the driver is done with a
/// held picture's buffers, so they are abandoned rather than destroyed.
#[test]
fn held_buffers_are_abandoned_when_end_of_stream_fails() {
	let mut frame = [0u8; 12];
	let mut session = mock::session(rate_config(1_000_000, 100_000));
	let encoder = mock::encoder_of(&session);
	mock::driver(|driver| driver.input = Some((NonNull::from(&mut frame).cast(), 4)));
	let input = session.create_input_buffer().unwrap();
	let output = session.create_output_bitstream().unwrap();
	mock::driver(|driver| {
		driver.calls.clear();
		driver.encode.push_back(NVENCSTATUS::NV_ENC_ERR_NEED_MORE_INPUT);
		driver.eos = NVENCSTATUS::NV_ENC_ERR_GENERIC;
	});
	assert!(session
		.encode_picture(input, output, EncodePictureParams::default())
		.unwrap()
		.is_none());

	drop(session);
	assert_eq!(
		mock::driver(|driver| driver.calls.clone()),
		["encode", "eos", "destroy_encoder"]
	);
	assert!(encoder.upgrade().is_none(), "abandoned buffers kept the encoder alive");
}

/// A held mapped input is unmapped once the driver accepts end of stream, so
/// its registration maps again; without that proof it stays retired.
#[test]
fn held_mapping_is_unmapped_after_end_of_stream() {
	for eos in [NVENCSTATUS::NV_ENC_SUCCESS, NVENCSTATUS::NV_ENC_ERR_GENERIC] {
		let mut session = mock::session(rate_config(1_000_000, 100_000));
		// SAFETY: the scripted driver never dereferences the resource.
		let mut resource = unsafe {
			session.register_generic_resource(
				(),
				NV_ENC_INPUT_RESOURCE_TYPE::NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR,
				NonNull::<u8>::dangling().as_ptr().cast(),
				4,
				2,
			)
		}
		.unwrap();
		let output = session.create_output_bitstream().unwrap();
		mock::driver(|driver| {
			driver.encode.push_back(NVENCSTATUS::NV_ENC_ERR_NEED_MORE_INPUT);
			driver.eos = eos;
		});
		let held = session.encode_picture(resource.map().unwrap(), output, EncodePictureParams::default());
		assert!(held.unwrap().is_none());
		mock::driver(|driver| driver.calls.clear());

		drop(session);
		let calls = mock::driver(|driver| std::mem::take(&mut driver.calls));
		match eos == NVENCSTATUS::NV_ENC_SUCCESS {
			true => {
				assert_eq!(calls, ["eos", "unmap", "destroy_output"]);
				drop(resource.map().expect("the registration maps again"));
			}
			false => {
				assert_eq!(calls, ["eos"]);
				let error = resource.map().expect_err("an unconfirmed mapping was released");
				assert_eq!(error.kind(), ErrorKind::InvalidCall);
			}
		}
	}
}

/// Dropping the registration while the session holds its mapping hands the
/// registration to the session, which unregisters it and releases its owner
/// after unmapping; without proof the driver is done, both stay leaked.
#[test]
fn held_mapping_outlives_its_registration() {
	for eos in [NVENCSTATUS::NV_ENC_SUCCESS, NVENCSTATUS::NV_ENC_ERR_GENERIC] {
		let mut session = mock::session(rate_config(1_000_000, 100_000));
		let encoder = mock::encoder_of(&session);
		let owner = std::rc::Rc::new(());
		// SAFETY: the scripted driver never dereferences the resource.
		let mut resource = unsafe {
			session.register_generic_resource(
				owner.clone(),
				NV_ENC_INPUT_RESOURCE_TYPE::NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR,
				NonNull::<u8>::dangling().as_ptr().cast(),
				4,
				2,
			)
		}
		.unwrap();
		let output = session.create_output_bitstream().unwrap();
		mock::driver(|driver| {
			driver.encode.push_back(NVENCSTATUS::NV_ENC_ERR_NEED_MORE_INPUT);
			driver.eos = eos;
		});
		let held = session.encode_picture(resource.map().unwrap(), output, EncodePictureParams::default());
		assert!(held.unwrap().is_none());
		drop(resource);
		mock::driver(|driver| driver.calls.clear());

		drop(session);
		let calls = mock::driver(|driver| std::mem::take(&mut driver.calls));
		match eos == NVENCSTATUS::NV_ENC_SUCCESS {
			true => {
				assert_eq!(
					calls,
					["eos", "unmap", "unregister", "destroy_output", "destroy_encoder"]
				);
				assert_eq!(std::rc::Rc::strong_count(&owner), 1, "the owner was never released");
			}
			false => {
				assert_eq!(calls, ["eos", "destroy_encoder"]);
				assert_eq!(
					std::rc::Rc::strong_count(&owner),
					2,
					"an unconfirmed owner was released"
				);
			}
		}
		assert!(
			encoder.upgrade().is_none(),
			"the held registration kept the encoder alive"
		);
	}
}

#[test]
fn failed_wait_abandons_without_waiting_again() {
	let events = Events::default();
	assert!(pending(&events, true).finish().is_err());
	assert_eq!(*events.lock().unwrap(), ["wait", "abandon"]);

	let events = Events::default();
	drop(pending(&events, true));
	assert_eq!(*events.lock().unwrap(), ["wait", "abandon"]);
}

/// A preset value newer than the headers passes through as a plain value.
#[test]
fn preset_config_reports_an_unlisted_rate_control_mode() {
	let encoder = mock::encoder();
	mock::driver(|driver| driver.preset_rc_mode = NV_ENC_PARAMS_RC_MODE(0x7fff_0000));
	let preset = encoder
		.get_preset_config(
			NV_ENC_CODEC_H264_GUID,
			NV_ENC_PRESET_P1_GUID,
			NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_LOW_LATENCY,
		)
		.unwrap();
	assert_eq!(
		preset.presetCfg.rcParams.rateControlMode,
		NV_ENC_PARAMS_RC_MODE(0x7fff_0000)
	);
}

/// An encoder on CUDA device 0. Panics without one: the hardware tests that
/// call it are ignored by default and run with `--ignored` on an NVENC host.
fn encoder() -> Encoder {
	let cuda = CudaContext::new(0).expect("no CUDA device 0");
	Encoder::initialize_with_cuda(cuda).expect("NVENC refused CUDA device 0")
}

/// A session the driver will not hold frames for.
fn low_latency_session() -> Session {
	let encoder = encoder();
	let (codec, preset, tuning) = (
		NV_ENC_CODEC_H264_GUID,
		NV_ENC_PRESET_P1_GUID,
		NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_LOW_LATENCY,
	);
	let mut config = encoder.get_preset_config(codec, preset, tuning).unwrap().presetCfg;
	config.frameIntervalP = 1;
	config.rcParams.set_enableLookahead(0);
	config.rcParams.set_enableExtLookahead(0);
	let mut init = EncoderInitParams::new(codec, 320, 240);
	init.preset_guid(preset)
		.tuning_info(tuning)
		.enable_picture_type_decision();
	// SAFETY: the preset config holds no borrowed extension pointers.
	unsafe { init.encode_config(config) };
	encoder
		.start_session(NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12, init)
		.expect("low-latency session was refused")
}

/// P7 high-quality defaults, and an explicit lookahead or B-frame config, are
/// refused before the driver can accept a frame it will not give back.
/// A low-latency session still encodes.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn start_session_refuses_held_frames() {
	let encoder = encoder();
	let codec = NV_ENC_CODEC_H264_GUID;
	let preset = encoder
		.get_preset_config(
			codec,
			NV_ENC_PRESET_P7_GUID,
			NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_HIGH_QUALITY,
		)
		.unwrap()
		.presetCfg;
	assert!(
		preset.rcParams.enableLookahead() != 0 || preset.frameIntervalP > 1,
		"P7 high quality no longer holds frames"
	);
	let mut init = EncoderInitParams::new(codec, 320, 240);
	init.preset_guid(NV_ENC_PRESET_P7_GUID)
		.tuning_info(NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_HIGH_QUALITY)
		.enable_picture_type_decision();
	let error = encoder
		.start_session(NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12, init)
		.expect_err("preset lookahead or B-frames were accepted");
	assert_eq!(error.kind(), ErrorKind::InvalidParam);

	refuse_explicit(|config| config.rcParams.set_enableLookahead(1));
	refuse_explicit(|config| config.rcParams.set_enableExtLookahead(1));
	refuse_explicit(|config| config.frameIntervalP = 2);

	let mut session = low_latency_session();
	let input = session.create_input_buffer().unwrap();
	let output = session.create_output_bitstream().unwrap();
	let (data, picture_type, _, _) = session
		.encode_picture(input, output, EncodePictureParams::default())
		.unwrap()
		.expect("a low-latency frame was held")
		.finish()
		.expect("an allowed session did not encode");
	assert!(!data.is_empty());
	assert_eq!(picture_type, NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR);
}

fn refuse_explicit(set: fn(&mut NV_ENC_CONFIG)) {
	let encoder = encoder();
	let mut config = NV_ENC_CONFIG {
		frameIntervalP: 1,
		..Default::default()
	};
	set(&mut config);
	let mut init = EncoderInitParams::new(NV_ENC_CODEC_H264_GUID, 320, 240);
	// SAFETY: this config holds no borrowed extension pointers.
	unsafe { init.encode_config(config) };
	let error = encoder
		.start_session(NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12, init)
		.expect_err("held frames were accepted");
	assert_eq!(error.kind(), ErrorKind::InvalidParam);
}

/// A failed lock must not keep the session open: one still open at exit
/// deadlocks the driver's exit handler, so the process never exits.
/// Lookahead used to force that error, and [`Encoder::start_session`] now
/// refuses it, so the output pointer is cleared instead. The driver rejects
/// a null output immediately rather than waiting on a frame it does not have.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn failed_submission_releases_the_session() {
	let session = low_latency_session();
	let encoder = Rc::downgrade(&session.inner.encoder);

	let reject = || {
		let input = session.create_input_buffer().unwrap();
		let mut output = session.create_output_bitstream().unwrap();
		output.ptr = std::ptr::null_mut();
		Submission::new(input, output)
	};
	// One submission fails to finish and one is dropped unfinished.
	assert!(reject().finish().is_err(), "the driver locked a null output");
	drop(reject());

	drop(session);
	assert!(encoder.upgrade().is_none(), "failed submissions kept the session open");
}

/// End-of-stream transitions the session to `Session<Ended>` and lets existing
/// buffers destroy cleanly while dropping the encoder once everything releases.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn end_of_stream_transitions_to_ended_and_releases_buffers() {
	let session = low_latency_session();
	let encoder = Rc::downgrade(&session.inner.encoder);
	let input = session.create_input_buffer().unwrap();
	let output = session.create_output_bitstream().unwrap();

	let ended: Session<Ended> = session.end_of_stream().expect("end of stream was refused");
	// The buffers and ended session still destroy cleanly without sending EOS twice.
	drop((input, output, ended));
	assert!(encoder.upgrade().is_none(), "ended session kept the encoder alive");
}
