#!/bin/bash
# Runs ON the g4dn.metal (Ubuntu 24.04): MacBox at a pinned commit, init/doctor/build only, then
# whether a Vulkan device exists on the T4 (Mesa: NVK via nouveau; MacBox's image ships Mesa only).
# Stops before `macbox create`: no macOS or Xcode is downloaded.
#   ssh ... 'bash -s' < macbox-remote.sh 2>&1 | tee macbox-remote.log
set -x
PIN=b592323ce94e658bf60039b5a3eb86163075fab2
date -u; uname -a; nproc; free -g; lscpu | grep -E 'Model name|Virtualization|Flags' | cut -c1-200
ls -l /dev/kvm /dev/dri 2>&1; lspci -nn | grep -iE 'vga|3d|nvidia'
sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq docker.io git vulkan-tools mesa-vulkan-drivers pciutils >/dev/null
sudo usermod -aG docker,kvm,render ubuntu
# The AWS kernel: is nouveau there, and does it bind the T4 (render node)?
modinfo nouveau 2>&1 | head -3; sudo modprobe nouveau 2>&1; sleep 5; ls -l /dev/dri 2>&1; sudo dmesg | grep -iE 'nouveau|drm' | tail -20
VK_LOADER_DEBUG=error vulkaninfo --summary 2>&1 | head -40
git clone -q https://github.com/TUNA-NOPE/macbox ~/macbox && cd ~/macbox && git checkout -q $PIN && git log -1 --format='%H %cd'
sg docker -c './macbox init' 2>&1 | tail -20
sg docker -c './macbox doctor' 2>&1; echo "doctor exit=$?"
time sg docker -c './macbox build' > ~/build.log 2>&1; echo "build exit=$?"; tail -60 ~/build.log
# Inside MacBox's own image: does Vulkan see a GPU through the render node?
for n in /dev/dri/renderD*; do sg docker -c "docker run --rm --device $n macbox:run sh -c 'vulkaninfo --summary 2>&1 || ls /usr/share/vulkan/icd.d'" 2>&1 | head -40; done
docker images 2>&1 | head
