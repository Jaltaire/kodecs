#!/usr/bin/env just --justfile

export RUST_BACKTRACE := "1"

# List the available recipes.
default:
	just --list

# Download and unpack the hash-pinned inputs inputs.txt (or the manifest given, `-` for stdin)
# lists into the shared cache, eight at a time, skipping any already there. Builds and tests read them offline, and fail without them.
[positional-arguments]
fetch manifest="inputs.txt":
	#!/usr/bin/env bash
	set -euo pipefail
	# build.rs's cache_dir() computes the same path; on Windows it reads USERPROFILE.
	home=$HOME
	if command -v cygpath > /dev/null; then
		home=$(cygpath -u "$USERPROFILE")
	fi
	export cache=${XDG_CACHE_HOME:-$home/.cache}/kodecs
	mkdir -p "$cache"
	fetch() {
		set -euo pipefail
		local name=$1 sha256=$2 url=$3
		echo "fetching $name from $url" >&2
		# Global, so the trap still sees it as each `bash -c` exits.
		tmp=$(mktemp -d "$cache/.$sha256.XXXXXX")
		trap 'rm -rf "$tmp"' EXIT
		curl -fsSL -o "$tmp/archive" "$url"
		echo "$sha256  $tmp/archive" | sha256sum -c --quiet
		mkdir "$tmp/tree"
		case $url in
			# Kept packed: the H.264 conformance zips hold gigabytes of encoder traces no test reads.
			*.zip) mv "$tmp/archive" "$tmp/tree/archive.zip" ;;
			# A bare stream, such as a benchmark clip, kept under one name whatever its URL's.
			*.264) mv "$tmp/archive" "$tmp/tree/stream.264" ;;
			*) tar -xzf "$tmp/archive" -C "$tmp/tree" --strip-components=1 ;;
		esac
		# A concurrent fetch may win the rename; its tree is the same.
		mv -T "$tmp/tree" "$cache/$sha256" 2> /dev/null || [[ -d $cache/$sha256 ]]
	}
	export -f fetch
	# `-` reads stdin: Git Bash rewrites a /dev/stdin argument before just.exe sees it, and its
	# /dev/stdin cannot open the pipe just.exe passes on.
	if [[ $1 == - ]]; then
		manifest=$(cat)
	else
		manifest=$(< "$1")
	fi
	# The ITU serves each connection under 1 MB/s, so its archives download in parallel.
	while read -r name sha256 url; do
		[[ -z $name || $name == \#* || -d $cache/$sha256 ]] || echo "$name $sha256 $url"
	done <<< "$manifest" | xargs -r -n 3 -P 8 bash -c 'fetch "$@"' fetch

# Fetch every input but the H.264 conformance archives (1.6 GB from a slow server), which only
# kodecs-h264-harness's tests and kodecs-h264-reference read, the benchmark clips, which only
# its benches and tests read, and the clips' raw sources; not builds or fuzz targets.
[private]
fetch-builds:
	#!/usr/bin/env bash
	set -euo pipefail
	grep -v -e '^h264-' -e '^clip-' -e '^source-' inputs.txt | just fetch -

# Fetch every input but the benchmark clips, which only kodecs-h264-reference reads, and their
# raw sources.
[private]
fetch-tests:
	#!/usr/bin/env bash
	set -euo pipefail
	grep -v -e '^clip-' -e '^source-' inputs.txt | just fetch -

# Fetch every input but the clips' raw sources (500 MB of y4m), which only
# kodecs-h264-harness/clips/encode.sh and kodecs-h264-reference's encoders read; `just fetch` gets
# them too.
[private]
fetch-decoders:
	#!/usr/bin/env bash
	set -euo pipefail
	grep -v '^source-' inputs.txt | just fetch -

# Fetch what `just bench [base]` reads: the decoders' inputs, plus the baseline commit's when
# it has an inputs.txt. Nightly runs it before benchmarking to save the inputs cache.
[private]
[positional-arguments]
fetch-bench base="": fetch-decoders
	#!/usr/bin/env bash
	set -euo pipefail
	if [[ -n $1 ]] && git cat-file -e "$1:inputs.txt" 2>/dev/null; then
		git show "$1:inputs.txt" | grep -v '^source-' | just fetch -
	fi

# Lint, format-check, and compile every crate; elsewhere than Windows, `just test` lints the test,
# bench, and example targets in its own build. kodecs-h264-reference compiles on Linux alone, in the
# flake's .#reference-build shell, which skips OpenH264; `just reference` runs it. Each part is a
# quest.toml task, which `just ci` skips when its inputs match a pass this host recorded.
check: quest-check lint clippy clippy-reference

[private]
quest-check:
	quest check

[private]
lint:
	#!/usr/bin/env bash
	set -euo pipefail
	# Doc examples compile, and run unless they need hardware (`no_run`); an ignored one drifts unseen.
	# grep exits 1 on no match; 0 is a match and 2 an error, and both fail.
	found=0
	grep -rnE --include='*.rs' '```[a-z_,[:space:]]*ignore' kodecs-*/ || found=$?
	if [ "$found" -ne 1 ]; then
		echo 'use no_run, not ignore, for a doc example that cannot run here' >&2
		exit 1
	fi
	# Nightly fuzzes only what fuzz.yml's matrix names, so a target missing from it never runs.
	for shim in kodecs-*/fuzz/fuzz_targets/*.rs; do
		target=$(basename "$shim" .rs)
		if ! grep -qxE "[[:space:]]+- $target" .github/workflows/fuzz.yml; then
			echo "fuzz target $target ($shim) is missing from .github/workflows/fuzz.yml's matrix" >&2
			exit 1
		fi
	done
	cargo fmt --all --check
	cargo shear
	cargo sort --workspace --check

[private]
clippy: fetch-builds
	#!/usr/bin/env bash
	set -euo pipefail
	# Elsewhere `just test` lints every target in swole test's build, which this would only repeat.
	if command -v cygpath > /dev/null; then
		# No --workspace: the default members leave out kodecs-h264-reference.
		cargo clippy --all-targets --all-features --locked -- -D warnings
	fi
	# kodecs-h264's syntax alone, as kodecs-h265 takes it, which the workspace's feature
	# unification would otherwise hide.
	cargo clippy -p kodecs-h264 -p kodecs-h265 --no-default-features --locked -- -D warnings
	# Its decoder without the encoder, tests included, so neither reaches into `encode`.
	cargo clippy -p kodecs-h264 --all-targets --no-default-features --features decode --locked -- -D warnings
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked

# Its tests and benches, so a kodecs-h264 API change that breaks them fails here, not in the
# Nightly. Windows has no Nix for the C libraries it binds, and the Linux merge queue covers it.
[private]
clippy-reference: fetch-builds
	#!/usr/bin/env bash
	set -euo pipefail
	if [ "$(uname -s)" = Linux ]; then
		nix develop .#reference-build --command \
			cargo clippy -p kodecs-h264-reference --all-targets --all-features --locked -- -D warnings
	else
		echo "just check: skipped kodecs-h264-reference, as it needs Nix's FFmpeg, x264, and libvmaf on Linux" >&2
	fi

# Run every crate's tests, doctests included, but kodecs-h264-reference's (`just reference`).
# Elsewhere than Windows, swole runs each test binary's tests in parallel batches, sandboxed on
# Linux with a deterministic clock (`swole test --help`).
test: fetch-tests
	#!/usr/bin/env bash
	set -euo pipefail
	# swole test is Unix-only, and the Windows Nightly runs this recipe through Git Bash.
	if command -v cygpath > /dev/null; then
		cargo test --all-targets --all-features --locked
	else
		# Packages Linux's sandbox cannot run, on the host's clock, files, and environment: kodecs-alsa
		# reads KODECS_LIBASOUND, which the sandbox clears, and its null PCM probes /dev for cards;
		# kodecs-pipewire's daemon arms real timers and reaches journald; kodecs-v4l reads
		# /proc/self/maps, which Landlock denies; and the harnesses read the inputs `just fetch`
		# caches outside the workspace, some tests for seconds, hence the longer bound.
		host=(kodecs-alsa kodecs-pipewire kodecs-v4l kodecs-h264-harness kodecs-opus-harness)
		sandboxed=(--workspace --exclude kodecs-h264-reference)
		for package in "${host[@]}"; do
			sandboxed+=(--exclude "$package")
		done
		# Every target, linted with warnings denied in the same build: naming them runs the
		# harness = false benches once each, to check they still run, and builds the examples.
		targets=(--lib --bins --tests --benches --examples --all-features --locked)
		swole test -- "${sandboxed[@]}" "${targets[@]}"
		swole test --no-sandbox --real-time --timeout 5m -- "${host[@]/#/--package=}" "${targets[@]}"
	fi
	cargo test --doc --all-features --locked
	# An unmangled global symbol in kodecs-h264, such as a `global_asm!` `.globl`, collides when a
	# binary links two of its major versions. Here, not in `check`: only a build emits the rlib.
	if [ "$(uname -s)" = Linux ]; then
		rlib=$(cargo test --bench kernels --all-features --locked --no-run --message-format=json 2> /dev/null |
			jq -r 'select(.reason == "compiler-artifact" and .target.name == "kodecs_h264" and (.target.kind | index("lib")))
				| .filenames[] | select(endswith(".rlib"))')
		# Exactly one path: none, or a multi-line value, names no file.
		[ -f "$rlib" ] || { echo "just test: expected one kodecs-h264 rlib, got: $rlib" >&2; exit 1; }
		# Assigned apart from the test so an nm failure fails the recipe. Rust's v0 and legacy
		# manglings start with _R and _ZN; rlibs' metadata members have no symbols to report.
		symbols=$(nm --defined-only --extern-only "$rlib" 2> >(grep -v ': no symbols$' >&2))
		unmangled=$(awk '$2 == "T" && $3 !~ /^(_R|_ZN)/' <<< "$symbols")
		if [ -n "$unmangled" ]; then
			echo "just test: kodecs-h264 exports unmangled symbols:" >&2
			echo "$unmangled" >&2
			exit 1
		fi
	fi

# Lint and test kodecs-h264-reference, which loads OpenH264 and links libavcodec, x264, and
# libvmaf, so the merge queue only compiles it and leaves its tests to this recipe and the
# nightly: it checks both decoders against the conformance streams, cross-checks them on the
# benchmark clips, replays the differential and h265_differential fuzz targets' corpora, and
# checks every reference encoder's streams on the raw sources against its reconstruction, in the
# flake's .#reference shell, which alone builds OpenH264.
reference: fetch
	nix develop .#reference --command cargo clippy -p kodecs-h264-reference --all-targets --all-features --locked -- -D warnings
	nix develop .#reference --command env RUSTDOCFLAGS="-D warnings" cargo doc -p kodecs-h264-reference --no-deps --all-features --locked
	nix develop .#reference --command cargo test -p kodecs-h264-reference --all-targets --all-features --locked

# Print each encoder's BD-rate against x264 `medium`, by PSNR, SSIM, and VMAF, on every raw source,
# live at a bitrate and at fixed QPs, and every picture intra, which swole would recompute in each
# of its passes as `just bench` setup. `just compression live-qp camera` prints one mode on the
# sources whose names start with `camera`.
[positional-arguments]
compression *args: fetch
	nix develop .#reference --command cargo run --release --locked -p kodecs-h264-reference --example compression -- "$@"

# Stream kodecs-v4l's V4L2 capture through the kernel's vivid
# virtual camera (`sudo modprobe vivid` first); without one the tests fail.
# One thread: the tests share a vivid node, and a second stream
# configuring its queue gets EBUSY.
v4l2:
	#!/usr/bin/env bash
	set -euo pipefail
	# The crate is empty elsewhere, so the tests would pass by running none.
	[ "$(uname -s)" = Linux ] || { echo "just v4l2 needs Linux" >&2; exit 1; }
	cargo test -p kodecs-v4l --lib --locked -- --ignored --test-threads=1 vivid::

# Interpret the FFI crates' offline tests under Miri, in the flake's .#nightly shell, to catch the
# undefined behavior in their unsafe code that a native run misses. Tests that dlopen a library or
# spawn a process are `cfg_attr(miri, ignore)`. The Nightly runs it.
miri:
	#!/usr/bin/env bash
	set -euo pipefail
	# The crates are empty elsewhere, so the tests would pass by running none.
	[ "$(uname -s)" = Linux ] || { echo "just miri needs Linux" >&2; exit 1; }
	miri() { nix develop .#nightly --command cargo miri test --locked "$@"; }
	miri -p kodecs-alsa
	# The fuzz regression replay reads its inputs from disk, which isolation refuses.
	MIRIFLAGS=-Zmiri-disable-isolation miri -p kodecs-pipewire
	# The mocked display opens /dev/null, which isolation refuses.
	MIRIFLAGS=-Zmiri-disable-isolation miri -p kodecs-vaapi
	# These keep an allocation the driver may still read alive by leaking it, and assert they do.
	# Only they run without leak checks; a renamed one then fails the first run's.
	leaky=(
		safe::buffer::test::a_forgotten_mapping_retains_the_owner
		safe::buffer::test::a_mapping_never_unmapped_refuses_the_next
		safe::buffer::test::an_abandoned_mapping_retains_the_owner
		safe::buffer::test::failed_unmap_retains_the_owner
		safe::buffer::test::failed_unregister_on_drop_retains_the_owner
		safe::session::test::failed_wait_abandons_without_waiting_again
		safe::session::test::held_mapping_outlives_its_registration
	)
	miri -p kodecs-nvenc -- --exact "${leaky[@]/#/--skip=}"
	MIRIFLAGS=-Zmiri-ignore-leaks miri -p kodecs-nvenc --lib -- --exact "${leaky[@]}"

# Run the FFI crates' live tests under AddressSanitizer and LeakSanitizer, in the flake's .#nightly
# shell: kodecs-pipewire's against a private PipeWire daemon, kodecs-alsa's against libasound's
# `null` PCM, and kodecs-v4l's against the kernel's vivid camera (`sudo modprobe vivid` first;
# without one they fail). Only the Rust side is instrumented, so ASan catches the crates' own bad
# accesses, callbacks C makes included, and bad frees of C memory, but not a bad access made
# entirely inside the C libraries; LSan catches leaks on either side. The Nightly runs it.
sanitize:
	#!/usr/bin/env bash
	set -euo pipefail
	# The crates are empty elsewhere, so the tests would pass by running none.
	[ "$(uname -s)" = Linux ] || { echo "just sanitize needs Linux" >&2; exit 1; }
	# PipeWire unloads its plugins by default, taking the globals that still reach their
	# allocations with them, so LSan reports those allocations as leaks.
	export PIPEWIRE_DLCLOSE=false
	export LSAN_OPTIONS="suppressions=$PWD/lsan.supp:print_suppressions=0"
	sanitize() {
		# --target keeps the instrumentation off build scripts and proc-macros, and -Zbuild-std
		# instruments std too.
		nix develop .#nightly --command bash -c '
			host=$(rustc -vV | sed -n "s/^host: //p")
			export RUSTFLAGS=-Zsanitizer=address RUSTDOCFLAGS=-Zsanitizer=address
			exec cargo test -Zbuild-std --target "$host" --target-dir "${CARGO_TARGET_DIR:-target}/sanitize" \
				--locked "$@"' sanitize "$@"
	}
	sanitize -p kodecs-pipewire -p kodecs-alsa --lib --tests
	# One thread, as in `just v4l2`.
	sanitize -p kodecs-v4l --lib -- --ignored --test-threads=1 vivid::

# Check every crate release-plz publishes against its last release on crates.io, by its default
# features (the others, such as kodecs-h264's `internals`, carry no semver promise). A breaking
# change fails it unless a breaking commit (`!` or a `BREAKING CHANGE` footer) since that release
# announces one, when it only warns. The Nightly runs it.
semver:
	#!/usr/bin/env bash
	set -euo pipefail
	# release-plz has not published these yet, so they have no baseline.
	unreleased=$(awk '/^\[\[package\]\]/ { name = "" } /^name = / { gsub(/"/, "", $3); name = $3 }
		/^release = false/ { print name }' .release-plz.toml)
	# Assigned apart from the loop, so a failure stops the recipe.
	crates=$(cargo metadata --no-deps --format-version 1 --locked | jq -r '.packages[]
		| select(.publish != [])
		| "\(.name) \(.version) \(.manifest_path | sub("/Cargo.toml$"; "") | ltrimstr("'"$PWD"'/"))"')
	strict=()
	announced=()
	while read -r name version dir; do
		if grep -qxF "$name" <<< "$unreleased"; then
			continue
		fi
		tag=$name-v$version
		# A version published by hand, as a crate's first is, has no tag to scan from.
		if ! git rev-parse --quiet --verify "$tag^{commit}" > /dev/null; then
			echo "just semver: no tag $tag, so any breaking change in $name fails" >&2
			strict+=(--package "$name")
		elif [[ -n $(git log -1 -E --format=%h --grep='^[a-z]+(\([^)]*\))?!:' --grep='^BREAKING[ -]CHANGE:' \
			"$tag..HEAD" -- "$dir") ]]; then
			announced+=(--package "$name")
		else
			strict+=(--package "$name")
		fi
	done <<< "$crates"
	check() { cargo semver-checks check-release --default-features "$@"; }
	if [[ ${#announced[@]} -gt 0 ]]; then
		# cargo-semver-checks exits 100 on a breaking change, and otherwise on an error.
		status=0
		check "${announced[@]}" || status=$?
		if [[ $status -eq 100 ]]; then
			message="just semver: breaking changes above, in crates a breaking commit since their release announces"
			[[ -n ${GITHUB_ACTIONS:-} ]] && echo "::warning::$message" || echo "$message" >&2
		elif [[ $status -ne 0 ]]; then
			exit "$status"
		fi
	fi
	if [[ ${#strict[@]} -gt 0 ]]; then
		check "${strict[@]}"
	fi

# Run the ignored live interop tests of kodecs-rtmp and kodecs-srt against FFmpeg and libsrt's
# srt-live-transmit over loopback, in the `.#interop` shell that has both. One thread: each test
# runs its peers one at a time on host time.
interop:
	nix develop .#interop --command cargo test -p kodecs-rtmp -p kodecs-srt --test interop --locked -- --ignored --test-threads=1

# Run the ignored kodecs-nvenc tests against the host NVIDIA driver on Linux.
nvidia:
	#!/usr/bin/env bash
	set -euo pipefail
	[[ "$(uname -s)" == Linux ]] || { echo "just nvidia needs Linux" >&2; exit 1; }
	# Adding the whole host directory can shadow the dev shell's libc.
	driver_dir=$(mktemp -d)
	trap 'rm -rf -- "$driver_dir"' EXIT
	kodecs-nvenc/link-driver.sh "$driver_dir" libcuda.so.1 libnvidia-encode.so.1 libnvcuvid.so.1
	LD_LIBRARY_PATH="$driver_dir" cargo test -p kodecs-nvenc --locked -- --ignored

# Run the ignored kodecs-vaapi tests on each Intel and AMD render node in turn, with the
# .#vaapi shell's libva, drivers, and FFmpeg. Fails if no such node exists, or if any
# node lacks an encoder, decoder, or video processor the tests use.
vaapi:
	#!/usr/bin/env bash
	set -euo pipefail
	[[ "$(uname -s)" == Linux ]] || { echo "just vaapi needs Linux" >&2; exit 1; }
	# libva picks each node's driver itself; an inherited override would force one on every node.
	unset LIBVA_DRIVER_NAME
	nodes=()
	for node in /dev/dri/renderD*; do
		vendor=/sys/class/drm/${node##*/}/device/vendor
		# A node with no PCI parent, such as vgem or an SoC GPU, has no vendor file.
		[[ -r $vendor ]] || continue
		# Intel's and AMD's PCI vendor IDs: kodecs-vaapi has no driver for another GPU.
		case $(< "$vendor") in
			0x8086 | 0x1002) nodes+=("$node") ;;
		esac
	done
	if [[ ${#nodes[@]} -eq 0 ]]; then
		echo "just vaapi: no Intel or AMD render node under /dev/dri" >&2
		exit 1
	fi
	# Every node runs, so one GPU's failure does not hide another's.
	failed=()
	for node in "${nodes[@]}"; do
		echo "just vaapi: testing $node" >&2
		KODECS_VAAPI_DEVICE=$node nix develop .#vaapi --command \
			cargo test -p kodecs-vaapi --lib --locked -- --ignored || failed+=("$node")
	done
	if [[ ${#failed[@]} -gt 0 ]]; then
		echo "just vaapi: failed on ${failed[*]}" >&2
		exit 1
	fi

# Time the default members' bench targets with swole: `just bench` alone, `just bench <commit>`
# beside that commit's, printing each change. Pass swole's options after the commit, and
# Cargo's after `--`, such as `just bench main -- -p kodecs-rtmp`, or `-- -p kodecs-h264-reference`
# for OpenH264 and FFmpeg.
[positional-arguments]
bench *args:
	#!/usr/bin/env bash
	set -euo pipefail
	base=
	if [[ -n ${1:-} && $1 != -* ]]; then
		base=$(git rev-parse --verify --end-of-options "$1^{commit}")
	fi
	just fetch-bench "$base"
	if [[ -n $base ]] && ! git cat-file -e "$base:inputs.txt" 2>/dev/null; then
		if git cat-file -e "$base:kodecs-opus-harness" 2>/dev/null; then
			# Before inputs.txt the baseline loaded libopus from its Nix shell.
			libraries=$(nix develop "git+file:.?rev=$base&shallow=1" --command \
				printenv KODECS_LIBOPUS_1_3_1 KODECS_LIBOPUS_1_6_1)
			mapfile -t paths <<< "$libraries"
			export KODECS_LIBOPUS_1_3_1="${paths[0]}" KODECS_LIBOPUS_1_6_1="${paths[1]}"
		fi
	fi
	exec nix develop .#bench --command swole bench "$@"

# Prove kodecs-h264's parsers, reference picture management, and kernel calls with Verus, in the flake's .#verus
# shell, whose pinned toolchain the default shell leaves out. Verus releases only for Linux,
# so elsewhere this skips, saying so, and the merge queue proves it.
verify:
	#!/usr/bin/env bash
	set -euo pipefail
	if [ "$(uname -s)" != Linux ]; then
		echo "just verify: skipped, as Verus runs only on Linux; the merge queue runs it" >&2
		exit 0
	fi
	nix develop .#verus --command cargo verus verify --locked --manifest-path kodecs-h264/verify/Cargo.toml \
		--target-dir "${CARGO_TARGET_DIR:-target}/verus"

# The gate the merge queue runs (queue-build.yml); run it before pushing. Elsewhere than Windows it
# runs quest.toml's gate tasks at once, each skipped when its inputs match a pass this host
# recorded (`quest test --help`); `--no-cache` runs them all. Windows ignores the arguments.
[positional-arguments]
ci *args:
	#!/usr/bin/env bash
	set -euo pipefail
	# Git Bash on Windows has no Nix for the tasks' shells, so it runs the recipes in turn.
	if command -v cygpath > /dev/null; then
		exec just check test verify
	fi
	exec quest test --tier gate --all "$@"

# Fix what the checks can fix themselves.
fix: fetch-builds
	# No --workspace, as in `just check`: kodecs-h264-reference needs the .#reference-build shell,
	# so fix its lints there by hand.
	cargo clippy --fix --allow-staged --allow-dirty --all-targets --all-features
	cargo shear --fix
	cargo sort --workspace
	cargo fmt --all

# Publish every version crates.io lacks, then open or refresh the release PR (release.yml).
release:
	release-plz release --git-token "$GITHUB_TOKEN"
	release-plz release-pr --git-token "$GITHUB_TOKEN"

# Fuzz a target of any <crate>/fuzz/ by name: `just fuzz amf0 -- -max_total_time=300`.
# `just fuzz --minimize amf0` shrinks its corpus. The .#fuzz shell supplies nightly Rust
# and cargo-fuzz (install both on Windows). `just test` replays regressions on stable, and
# `just reference` those of kodecs-h264-reference's FFmpeg-backed targets.
[positional-arguments]
fuzz *args: fetch-builds
	#!/usr/bin/env bash
	set -euo pipefail
	action=run
	if [[ ${1:-} == --minimize ]]; then
		action=cmin
		shift
	fi
	target=${1:?usage: just fuzz [--minimize] TARGET [ARGS...]}
	shift

	shopt -s nullglob
	shims=(./*/fuzz/fuzz_targets/"$target".rs)
	shopt -u nullglob
	if [[ ${#shims[@]} -ne 1 ]]; then
		echo "expected one fuzz target named $target, found ${#shims[@]}: ${shims[*]}" >&2
		exit 1
	fi
	crate=$(basename "$(dirname "$(dirname "$(dirname "${shims[0]}")")")")
	dir=$crate/fuzz

	if [[ "$action" == run && -f $crate/examples/fuzz-seeds.rs ]]; then
		# Regenerate the seeds, so the corpus follows the code rather than a stale run.
		cargo run --locked -q -p "$crate" --features fuzz --example fuzz-seeds -- "$dir"/seeds
	fi
	mkdir -p "$dir"/corpus/"$target"

	# Cargo can find an installed subcommand in CARGO_HOME/bin before searching PATH.
	fuzz_command=(nix develop .#fuzz --command cargo-fuzz)
	if command -v cygpath > /dev/null; then
		# Windows: PATH needs the POSIX form, and MSVC links libFuzzer only against Visual
		# Studio's AddressSanitizer runtime, even with `-s none`.
		sysroot=$(rustup run nightly rustc --print sysroot)
		sysroot=$(cygpath -u "$sysroot")
		# vswhere's documented fixed location; folder 42 is Program Files (x86), even under WOW64.
		vswhere="$(cygpath -F 42)/Microsoft Visual Studio/Installer/vswhere.exe"
		[[ -x $vswhere ]] || { echo "just fuzz needs Visual Studio, but $vswhere is missing" >&2; exit 1; }
		vs=$("$vswhere" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.ASAN -property installationPath)
		if [[ -z $vs ]]; then
			echo "just fuzz needs Visual Studio's C++ AddressSanitizer component (Microsoft.VisualStudio.Component.VC.ASAN)" >&2
			exit 1
		fi
		# The fuzzer loads the ASan runtime DLL, which only a Developer prompt puts on PATH.
		vs=$(cygpath -u "$vs")
		msvc=$(tr -d '[:space:]' < "$vs/VC/Auxiliary/Build/Microsoft.VCToolsVersion.default.txt")
		export PATH="$sysroot/bin:$vs/VC/Tools/MSVC/$msvc/bin/Hostx64/x64:$PATH"
		# A child finds the rustup proxy beside cargo-fuzz before searching PATH.
		export RUSTUP_TOOLCHAIN=nightly
		fuzz_command=(cargo fuzz)
	elif [[ $crate == kodecs-h264-reference ]]; then
		# Its targets load OpenH264 and bind libavcodec, from the .#reference shell.
		fuzz_command=(nix develop .#reference --command "${fuzz_command[@]}")
	fi
	# Fat LTO drops sanitizer-coverage globals ASan references; keep symbols for reports.
	export CARGO_PROFILE_RELEASE_LTO=false
	export CARGO_PROFILE_RELEASE_STRIP=none

	# libFuzzer writes what it discovers to the first corpus directory, so the generated
	# seeds and test data after it stay read-only.
	corpora=("$dir"/corpus/"$target")
	if [[ "$action" == run && -d $dir/seeds/$target ]]; then
		corpora+=("$dir"/seeds/"$target")
	fi
	# A crate's checked-in test streams seed it too, so a cold cache starts from valid input.
	if [[ "$action" == run && -d $crate/tests/data ]]; then
		corpora+=("$crate"/tests/data)
	fi
	exec "${fuzz_command[@]}" "$action" --fuzz-dir "$dir" "$target" "${corpora[@]}" "$@"
