#!/bin/sh
# PID 1 of a lab microVM: one customer, one app. The root filesystem is read-only;
# the iOS runtime is a second read-only device: virtio-blk (/dev/vdb) or pmem with DAX (/dev/pmem0).
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev 2>/dev/null
echo 1 > /proc/sys/vm/overcommit_memory  # sable reserves address space up front, as on a host
mount -t tmpfs tmpfs /tmp; mkdir -p /dev/shm; mount -t tmpfs shm /dev/shm
mount -t tmpfs tmpfs /lab/cache; cp -a /lab/cache-seed/. /lab/cache/
modprobe -q virtio_pmem 2>/dev/null; modprobe -q nd_pmem 2>/dev/null
if [ -b /dev/pmem0 ]; then
  mount -o ro,dax=always,noload /dev/pmem0 /lab/apple/runtime/RuntimeRoot && echo LAB_RUNTIME pmem-dax
else
  mount -o ro,noload /dev/vdb /lab/apple/runtime/RuntimeRoot && echo LAB_RUNTIME virtio-blk
fi
python3 /lab/bin/guest_run.py < /dev/console
echo LAB_DONE
echo o > /proc/sysrq-trigger
