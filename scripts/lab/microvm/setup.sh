#!/bin/bash
# Prepare microVM images on a bare-metal lab box (KVM): Firecracker, Cloud Hypervisor, a guest kernel,
# a read-only Ubuntu rootfs with sable + the guest runner, and the runtime as an ext4 image (2 MiB-aligned
# for pmem/DAX). Everything stays under /lab/vm on the box's encrypted volume.
set -euxo pipefail
V=/lab/vm; mkdir -p $V; cd $V
sudo apt-get install -y -qq debootstrap numactl e2fsprogs jq >/dev/null
gh() { curl -fsSL "https://api.github.com/repos/$1/releases/latest"; }
if [ ! -x fc/firecracker ]; then
  url=$(gh firecracker-microvm/firecracker | jq -r '.assets[].browser_download_url | select(endswith("aarch64.tgz"))' | head -1)
  mkdir -p fc && curl -fsSL "$url" | tar -xz -C fc && mv fc/release-*/firecracker-*-aarch64 fc/firecracker && echo "$url" > fc/VERSION
fi
if [ ! -x ch/cloud-hypervisor ]; then
  mkdir -p ch; url=$(gh cloud-hypervisor/cloud-hypervisor | jq -r '.assets[].browser_download_url | select(endswith("cloud-hypervisor-static-aarch64"))' | head -1)
  curl -fsSL -o ch/cloud-hypervisor "$url"; chmod +x ch/cloud-hypervisor; echo "$url" > ch/VERSION
fi
if [ ! -f kernel/Image ]; then
  # Cloud Hypervisor's guest kernel release (arm64 Image with virtio-pmem and DAX), used by both VMMs
  mkdir -p kernel; url=$(gh cloud-hypervisor/linux | jq -r '.assets[].browser_download_url | select(test("arm64|aarch64"; "i"))' | head -1)
  curl -fsSL -o kernel/Image "$url"; echo "$url" > kernel/VERSION
fi
if [ ! -f rootfs.ext4 ]; then
  sudo rm -rf root; sudo debootstrap --variant=minbase --include=python3,kmod noble root http://ports.ubuntu.com/ubuntu-ports >/dev/null
  sudo mkdir -p root/lab/bin root/lab/apple/runtime/RuntimeRoot root/lab/cache root/lab/cache-seed
  sudo cp /lab/target/release/sable /lab/bin/bar_remote.py /lab/bin/guest_run.py root/lab/bin/
  sudo cp /lab/bin/init.sh root/init.sh; sudo chmod +x root/init.sh
  sudo cp -a /lab/apple/agent /lab/apple/apps /lab/apple/devicetypes root/lab/apple/
  if [ -d /lab/apple/hostlib ]; then sudo cp -a /lab/apple/hostlib root/lab/apple/; fi
  sudo cp -a /lab/cache/. root/lab/cache-seed/
  # the host's Ubuntu kernel boots the guests (FS_DAX, virtio-blk built in); its modules give virtio-pmem
  sudo mkdir -p root/lib/modules && sudo cp -a /lib/modules/$(uname -r) root/lib/modules/
  sudo mkfs.ext4 -q -F -L root -d root rootfs.ext4 3G
fi
if [ ! -f kernel/Image-ubuntu ]; then
  sudo zcat /boot/vmlinuz-$(uname -r) > kernel/Image-ubuntu  # gzip of an arm64 Image (PE stub, ARM\x64 magic)
fi
if [ ! -f runtime.ext4 ]; then
  sz=$(( ($(sudo du -sm /lab/apple/runtime/RuntimeRoot | cut -f1) * 115 / 100 / 2 + 1) * 2 ))
  sudo mkfs.ext4 -q -F -b 4096 -L runtime -d /lab/apple/runtime/RuntimeRoot runtime.ext4 ${sz}M
  sudo truncate -s %2M runtime.ext4
fi
sudo chown -R ubuntu $V
ls -la $V $V/fc $V/ch $V/kernel; cat fc/VERSION ch/VERSION kernel/VERSION
