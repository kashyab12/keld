# MicroVM isolation: smoke test (N=1), c8g.metal-48xl, 2026-11-30

One SandboxDemo per VM (1 vCPU, 1 GiB), compositor test animation, 5 s of taps at 2/s, guest kernel =
the host's Ubuntu 7.0.0-1018-aws Image. Measured inside the guest. N=1 only: VMM PSS here counts every
runtime page that VM touched; at N>1 pmem/DAX pages are shared across VMs, so the equal-N run is still to do.

| Mode | spawn -> first frame | fps | tap p50 | VMM PSS (host) |
|---|---|---|---|---|
| Firecracker 1.18, runtime on virtio-blk | 2.32 s | 59.6 | 7.0 ms | 653 MB |
| Firecracker 1.18, runtime on virtio-pmem + DAX | 2.19 s | 59.4 | 7.0 ms | 1309 MB (N=1: shared pages counted whole) |
| Cloud Hypervisor v55, runtime on virtio-pmem + DAX | 1.91 s | 59.2 | 11.7 ms | 1330 MB (same) |
| Cloud Hypervisor v55, runtime on virtio-blk | 4.61 s | - | - | 1029 MB |

Plain process on Graviton (bar report): first frame 0.7 s warm, 59.4 fps, tap p50 7.5 ms.
Cloud Hypervisor's own guest kernel (ch-release-v7.2.8) lacks FS_DAX ("DAX unsupported by block device").
