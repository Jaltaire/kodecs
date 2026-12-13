#!/usr/bin/env bash
# Encodes the raw sources (sources.sh's directories) into the H.264 clips `just bench` decodes,
# writing OUT_DIR/<encoder>-<source>-<variant>.264 for each source and variant below, ready for
# upload.sh. Run in the flake's .#clips shell, or .#vaapi for VA-API.
#
#   encode.sh ENCODER SOURCES_DIR OUT_DIR
#
# ENCODER is x264 (reproducible from the pinned x264), nvenc, videotoolbox, vaapi-intel, or
# vaapi-amd. A VA-API encoder uses the render node KODECS_VAAPI_DEVICE names (default
# /dev/dri/renderD128), which must be that vendor's. NVENC off NixOS loads the NVIDIA driver from
# the host directory kodecs-nvenc/link-driver.sh picks, which KODECS_NVIDIA_DRIVER_DIR overrides.
set -euo pipefail

usage="usage: encode.sh x264|nvenc|videotoolbox|vaapi-intel|vaapi-amd SOURCES_DIR OUT_DIR"
encoder=${1:?$usage}
sources=${2:?$usage}
out=${3:?$usage}
mkdir -p "$out"

# Each live stream's profile, resolution, and slicing, which together cover Baseline, Main, and
# High, 720p and 1080p, and one slice and many. Baseline and Main code no B-frames, as low-latency
# streams such as WebRTC's do; High codes them, as broadcast encoders streaming to a server do.
# Many slices are what an RTP stream sized to its MTU carries: 1200-byte slices where an encoder
# can size them, else eight a picture.
variants=(baseline-720p baseline-1080p-slices main-720p high-1080p)

case $encoder in
vaapi-intel | vaapi-amd)
	device=${KODECS_VAAPI_DEVICE:-/dev/dri/renderD128}
	want=$([[ $encoder == vaapi-intel ]] && echo 0x8086 || echo 0x1002)
	node=$(readlink -f "$device")
	vendor=$(< "/sys/class/drm/${node##*/}/device/vendor")
	if [[ $vendor != "$want" ]]; then
		echo "$device is vendor $vendor, not $encoder's $want: set KODECS_VAAPI_DEVICE" >&2
		exit 1
	fi
	;;
videotoolbox)
	# Apple's hardware encoder ignores the slice size limit, and has no slice count, so its
	# 1080p Baseline stream codes one slice.
	variants=("${variants[@]/baseline-1080p-slices/baseline-1080p}")
	;;
nvenc)
	# Nix's FFmpeg finds the NVIDIA driver itself only on NixOS proper; elsewhere, WSL2 included,
	# it gets the host's driver libraries alone, as `just nvidia` does, since the whole host
	# directory can shadow the shell's libc.
	if [[ ! -e /etc/NIXOS || -e /dev/dxg ]]; then
		driver_dir=$(mktemp -d)
		trap 'rm -rf -- "$driver_dir"' EXIT
		"$(dirname -- "${BASH_SOURCE[0]}")/../../kodecs-nvenc/link-driver.sh" "$driver_dir" libcuda.so.1 libnvidia-encode.so.1
		export LD_LIBRARY_PATH=$driver_dir
	fi
	;;
x264) ;;
*)
	echo "$usage" >&2
	exit 1
	;;
esac

for source in camera screen; do
	for variant in "${variants[@]}"; do
		IFS=- read -r profile resolution slices <<< "$variant"
		input=$sources/$source/$source-$resolution.y4m
		# Two-second keyframe intervals and a one-second buffer at the bitrate, as live streams use.
		rate=$(head -c 100 "$input" | sed -n 's/.* F\([0-9]*\):\([0-9]*\) .*/\1 \2/p' | awk '{ print int($1 / $2 + 0.5) }')
		keyint=$((2 * rate))
		kbps=$([[ $resolution == 720p ]] && echo 2500 || echo 5000)
		bframes=$([[ $profile == high ]] && echo 2 || echo 0)
		file=$out/$encoder-$source-$variant.264
		echo "encoding $file" >&2

		# FFmpeg's hardware encoders share these.
		ffmpeg=(ffmpeg -nostdin -loglevel error -y)
		rc=(-b:v "${kbps}k" -maxrate "${kbps}k" -bufsize "${kbps}k" -g "$keyint" -bf "$bframes")
		case $encoder in
		x264)
			# One thread and CPU-independent algorithms, so the stream depends on neither the host's
			# core count nor its instruction set.
			args=(--quiet --no-progress --threads 1 --cpu-independent --preset veryfast --profile "$profile"
				--bitrate "$kbps" --vbv-maxrate "$kbps" --vbv-bufsize "$kbps" --keyint "$keyint" --bframes "$bframes")
			[[ $profile == high ]] || args+=(--tune zerolatency)
			[[ -z $slices ]] || args+=(--slice-max-size 1200)
			x264 "${args[@]}" -o "$file" "$input"
			;;
		nvenc)
			args=(-c:v h264_nvenc -preset p4 -tune ll -profile:v "$profile" "${rc[@]}")
			[[ -z $slices ]] || args+=(-slices 8)
			"${ffmpeg[@]}" -i "$input" "${args[@]}" "$file"
			;;
		vaapi-*)
			vaapi_profile=$([[ $profile == baseline ]] && echo constrained_baseline || echo "$profile")
			args=(-c:v h264_vaapi -profile:v "$vaapi_profile" "${rc[@]}")
			[[ -z $slices ]] || args+=(-slices 8)
			"${ffmpeg[@]}" -vaapi_device "$device" -i "$input" -vf format=nv12,hwupload "${args[@]}" "$file"
			;;
		videotoolbox)
			args=(-c:v h264_videotoolbox -allow_sw 0 -realtime 1 -profile:v "$profile" "${rc[@]}")
			[[ $profile == baseline ]] || args+=(-coder cabac)
			"${ffmpeg[@]}" -i "$input" "${args[@]}" "$file"
			;;
		esac
	done
done
