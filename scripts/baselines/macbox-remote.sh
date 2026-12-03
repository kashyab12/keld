#!/bin/bash
# Runs ON the g4dn.metal (Ubuntu 24.04): MacBox at a pinned commit, init/doctor/build only, then
# whether a Vulkan device exists on the T4 (Mesa: NVK via nouveau; MacBox's image ships Mesa only).
# Stops before `macbox create`: no macOS or Xcode is downloaded.
#   macbox-ec2.sh ssh 'bash -s' < macbox-remote.sh 2>&1 | tee macbox-remote.log
set -x
PIN=b592323ce94e658bf60039b5a3eb86163075fab2
date -u; uname -a; nproc; free -g; lscpu | grep -E 'Model name|Virtualization|Flags' | cut -c1-200
ls -l /dev/kvm /dev/dri 2>&1; lspci -nn | grep -iE 'vga|3d|nvidia'
sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq docker.io git vulkan-tools mesa-vulkan-drivers pciutils linux-firmware >/dev/null || exit 1
echo vm.max_map_count=2097152 | sudo tee /etc/sysctl.d/60-macbox.conf && sudo sysctl --system >/dev/null
sudo usermod -aG docker,kvm,render ubuntu
# The AWS kernel: is nouveau there, and does it bind the T4 (render node)?
modinfo nouveau 2>&1 | head -3; ls -R /lib/firmware/nvidia/tu104 2>&1 | head -30
# nouveau binds at boot, before linux-firmware is installed: reload it so it finds the TU104 firmware
# (gr/sec2/acr ucode; GSP-RM with NvGspRm=1). Without gr firmware there is no graphics engine for NVK.
sudo dmesg | grep -c 'gr: firmware unavailable'
sudo modprobe -r nouveau 2>&1; sudo modprobe nouveau 2>&1; sleep 8; sudo dmesg | grep -iE 'nouveau.*(firmware|gr:|gsp|error|fail)' | tail -12
 ls -l /dev/dri 2>&1; sudo dmesg | grep -iE 'nouveau|drm' | tail -20
sudo vulkaninfo --summary 2>&1 | grep -E 'deviceName|driverName|driverInfo'   # root: this shell isn't in render yet
if ! sudo vulkaninfo --summary 2>/dev/null | grep -qi nvk; then
  sudo modprobe -r nouveau; sudo modprobe nouveau config=NvGspRm=1 2>&1; sleep 10
  sudo dmesg | grep -iE 'nouveau.*(gsp|firmware|error|fail)' | tail -12
  sudo vulkaninfo --summary 2>&1 | grep -E 'deviceName|driverName|driverInfo'
fi
[ -d ~/macbox/.git ] || git clone -q https://github.com/TUNA-NOPE/macbox ~/macbox
cd ~/macbox || exit 1; git checkout -q $PIN && git log -1 --format='%H %cd'
sg docker -c './macbox init' 2>&1 | tail -20
sg docker -c './macbox doctor' 2>&1; echo "doctor exit=$?"
time sg docker -c './macbox build' > ~/build.log 2>&1; echo "build exit=$?"; tail -60 ~/build.log
# Inside MacBox's own image: does Vulkan see a GPU through the render node?
for n in /dev/dri/renderD*; do sg docker -c "docker run --rm --device $n macbox:run sh -c 'vulkaninfo --summary 2>&1 || ls /usr/share/vulkan/icd.d'" 2>&1 | head -40; done
docker images 2>&1 | head
