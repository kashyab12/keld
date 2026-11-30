# Cost of the VM boundary: processes vs one microVM per customer (2026-11-30)

c7g.metal (Graviton3, 64 vCPU, 128 GB, KVM, $2.312/h), us-east-2a, a **clean** data volume (never held a
macOS file; Sable's own libsystem), Sable commit 4d6a29e, N = 32 customers, one SandboxDemo each. Every app
runs the compositor test animation and is tapped twice a second for 30 s, with all copies measured in the
same window. VMs: 1 vCPU, 1 GiB, read-only Ubuntu rootfs, guest kernel = the host's Ubuntu
7.0.0-1018-aws. The iOS runtime (an 18 GB ext4 image) is a read-only second device. Drivers:
`scripts/lab/microvm/` and `scripts/lab/sizes_remote.py`. Raw JSON beside this file. In VMs, fps and
latency are measured inside the guest, so they exclude a host-to-guest input path.

| | Processes | Firecracker 1.18, runtime on virtio-blk | Firecracker 1.18, virtio-pmem + DAX | Cloud Hypervisor v55, virtio-pmem + DAX |
|---|---|---|---|---|
| Up | 31/32 (1 libdispatch SIGTRAP) | 32/32 | 32/32 | 32/32 |
| Spawn → first frame | ~0.7 s (32 in 1.7 s) | 3.25 s (app in guest 1.99 s) | 3.00 s (1.39 s) | 2.71 s (1.31 s) |
| fps median | 59.4 | 59.0 | 58.9 | 58.8 |
| Frame time p99 | 21.3 ms | 23.4 ms | 22.1 ms | 21.8 ms |
| Tap → frame p50 / p99 | 5.9 / 25.6 ms | 14.1 / 62.4 ms | 12.1 / 45.4 ms | 11.1 / 48.7 ms |
| **Host memory per customer** | **422 MB** | **684 MB** | **651 MB** | **662 MB** |
| App PSS (in its own kernel) | 267 MB | 434 MB | 252 MB | 254 MB |
| VMM PSS / RSS on the host | n/a | 667 / 669 MB | 653 / 1,324 MB | 673 / 1,346 MB |
| Guest memory used (of 1 GiB) | n/a | 381 MB + 447 MB page cache | 754 MB | 764 MB |

## Conclusion

**Memory: a microVM per customer costs about 230–260 MB more host memory per customer than a process,
+54–62% at N=32.**
- Frame rate and frame-time tails are unchanged.
- Tap latency roughly doubles: p50 6 → 11–14 ms, p99 26 → 45–62 ms.
- Launch goes from about 0.7 s to 2.7–3.3 s, including the guest boot.

**pmem + DAX works on both VMMs.** The runtime's pages are shared through the host page cache:
- Guest app PSS falls from 434 MB (virtio-blk) to about 252 MB, the same as a process.
- Host memory per customer barely moves, 684 → 651–662 MB. With a 1 GiB guest, the saving goes into
  `guest used` instead (754 MB against 381 MB).
- The most likely cost is the guest's `struct page` map for the 18 GB pmem device: about 280 MB of 64 B
  per 4 KiB page. Two ways to cut it:
  - a smaller runtime image (only the files Sable maps);
  - an `fsdax` namespace that keeps its memmap on the device (`ndctl create-namespace -m fsdax --map=dev`).
  Next run: measure that. Also F3, the snapshot clone (one booted template, N restores), which should
  remove both the boot time and the per-VM kernel memory.

**Firecracker and Cloud Hypervisor are within noise of each other** with pmem.
- CH's own guest kernel lacks FS_DAX, so use a distribution kernel.
- CH reads serial input only from a terminal.

**Verdict for now:** processes inside the hardening of docs/sandboxing.md are the density option. A
microVM per customer costs about 1.6× the memory and doubles tap latency at this commit. Per-VM cost
should fall a lot with snapshot clones and an on-device memmap, both still to measure. N=1 smoke results
from the c8g.metal-48xl are in ../isolation-smoke/.

Not run from docs/sandboxing.md §5 yet: gVisor (G1–G3), Firecracker snapshots (F3), Cloud Hypervisor
virtio-fs (C1), Nitro (N1), the W1/W2/W4a synthetic workloads, and density beyond N=32.
