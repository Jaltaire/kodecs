#!/usr/bin/env bash
# Loads the kernel's vivid virtual camera on a GitHub-hosted Ubuntu runner, for the tests that
# stream from it: a module load no merge queue runner should make. Azure kernels from 7.0 ship vivid
# in the base modules package and have no linux-modules-extra; older ones split it out there.
set -euo pipefail
if ! modinfo vivid > /dev/null 2>&1; then
	sudo apt-get update
	sudo apt-get install -y "linux-modules-extra-$(uname -r)"
fi
sudo modprobe vivid
sudo udevadm settle
# The runner user is not in the video group.
sudo chmod a+rw /dev/video*
