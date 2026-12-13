use super::*;

/// Every seed decodes, so the fuzzer starts from valid frames.
#[test]
fn seeds_are_accepted() {
	for (index, seed) in seeds().iter().enumerate() {
		match seed.target {
			"spa_pod" => assert!(spa_pod(&seed.data), "seed {index} refused"),
			target => panic!("seed {index} names unknown target {target}"),
		}
	}
}

/// Every seed value decodes back to itself, which a decoder and serializer that agree on a wrong
/// encoding would fail. Encodings stand in for values so NaN compares equal.
#[test]
fn values_round_trip() {
	for value in values() {
		let encoded = encode(&value);
		let (rest, decoded) = PodDeserializer::deserialize_any_from(&encoded).expect("a seed did not decode");
		assert!(rest.is_empty());
		assert_eq!(encode(&decoded), encoded, "{value:?} decoded as {decoded:?}");
	}
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays fixed
/// on the stable toolchain, in the suite CI already runs.
#[test]
fn regressions() {
	let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
		.join("fuzz/regressions");

	for (name, target) in TARGETS {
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
