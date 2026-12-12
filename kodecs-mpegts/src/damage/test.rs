use super::*;

#[test]
#[tracing_test::traced_test]
fn a_quiet_pid_starts_a_new_burst_between_summary_ticks() {
	let mut now = Instant::now();
	let mut log = Log::default();
	let error = super::super::Error::Malformed("broken PES".into());
	log.record(97, &error, now);
	now += INTERVAL / 2;
	log.record(97, &error, now);
	now += INTERVAL / 2;
	log.flush(now);
	// This PID is quiet for a full interval before the next global summary tick.
	now += INTERVAL / 2;
	log.record(97, &error, now);
	logs_assert(|lines| {
		let first = lines
			.iter()
			.filter(|line| line.contains("dropped a damaged TS unit"))
			.count();
		if first == 2 {
			Ok(())
		} else {
			Err(format!("expected an immediate new-burst warning, got {first}"))
		}
	});
}

#[test]
#[tracing_test::traced_test]
fn a_continuous_burst_logs_one_summary_per_interval() {
	let mut now = Instant::now();
	let mut log = Log::default();
	let error = super::super::Error::Malformed("broken PES".into());
	log.record(97, &error, now);
	for _ in 0..4 {
		now += INTERVAL / 2;
		log.record(97, &error, now);
	}
	drop(log);
	logs_assert(|lines| {
		let first = lines
			.iter()
			.filter(|line| line.contains("dropped a damaged TS unit"))
			.count();
		let summaries: Vec<_> = lines
			.iter()
			.filter(|line| line.contains("TS damaged-unit summary"))
			.collect();
		if first == 1 && summaries.len() == 3 && summaries[1].contains("count=2") {
			Ok(())
		} else {
			Err(format!(
				"expected one burst and three summaries, got {first}/{summaries:?}"
			))
		}
	});
}
