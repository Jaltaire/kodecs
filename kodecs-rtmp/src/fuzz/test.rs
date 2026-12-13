use super::session::{MILESTONES, Milestone, run, scripted};
use super::*;
use std::collections::BTreeSet;

/// Every seed decodes, so the fuzzer starts past the first marker, and every captured
/// connection reaches playing or publishing, so it starts past authorization too.
#[test]
fn seeds_are_accepted() {
	for (index, seed) in seeds().iter().enumerate() {
		match seed.target {
			// Modes 0 through 2 accept every request.
			"session" if seed.data[0] < 3 => {
				let mut reached = BTreeSet::new();
				assert!(run(&seed.data, &mut reached), "seed {index} failed");
				assert!(reached.contains(&Milestone::Streaming), "seed {index} stopped short");
			}
			// The scripted seeds that answer otherwise; see the test below.
			"session" => {}
			target => {
				let (_, body) = TARGETS
					.iter()
					.find(|(name, _)| *name == target)
					.unwrap_or_else(|| panic!("seed {index} names unknown target {target}"));
				assert!(body(&seed.data), "seed {index} for {target} refused");
			}
		}
	}
}

/// The scripted session seeds reach every path the target answers between them, so the fuzzer
/// starts from each.
#[test]
fn scripted_seeds_reach_every_milestone() {
	let mut reached = BTreeSet::new();
	for seed in scripted() {
		run(&seed.data, &mut reached);
	}
	for milestone in MILESTONES {
		assert!(reached.contains(&milestone), "no scripted seed reached {milestone:?}");
	}
}

/// A client that stops its stream while the server's `onStatus` or media for it is still in
/// flight keeps its session, so every scripted client seed, whatever it answers, runs to the end.
#[test]
fn scripted_clients_survive_stopping() {
	for seed in scripted() {
		if seed.data[0] % 3 != 0 {
			assert!(
				run(&seed.data, &mut BTreeSet::new()),
				"client seed with mode {} failed",
				seed.data[0]
			);
		}
	}
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays
/// fixed on the stable toolchain, in the suite CI already runs.
#[test]
fn regressions() {
	let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
		.join("fuzz/regressions");

	for (name, target) in TARGETS {
		// A target nothing has failed for yet has no directory; `fuzz/README.md` says what to
		// drop in here when something does.
		let dir = root.join(name);
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			continue;
		}
		let entries = std::fs::read_dir(&dir).expect("could not read the regression directory");
		for entry in entries {
			let path = entry.expect("could not read the regression directory").path();
			let data = std::fs::read(&path).expect("could not read a regression input");
			target(&data);
		}
	}
}
