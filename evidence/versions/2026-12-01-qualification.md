# iOS 26.5 build 23F77 qualification

The iPhone 15 Pro and iPad Pro 11-inch (M4) passed on one two-vCPU EC2
Linux instance. CoreSimulator also has 23F73 under the same iOS 26.5
identifier. Creating each device with the explicit 23F77 bundle path
selected the intended build. The booted device environment and its
SystemVersion.plist independently returned 23F77.

| Run | Physical hardware and OS | Revision and scope |
|---|---|---|
| Native reference | EC2 Mac M4, macOS 26.7.3 (25G342), Xcode 27.2 (27B52) | Saved phone reference from `d7c53b2`. iPad reference and both selector inventories at `1c65f11`. Agent and fixture sources matched between revisions. |
| Earlier Linux run | Same EC2 Mac M4, Lima Ubuntu 24.04 arm64 VM | Phone at `d7c53b2`. Rotation passed. The pan test and the standalone bridge fixture failed. The configured bridge test passed. |
| Primary Linux run | EC2 Graviton4, c8g.large, Ubuntu 24.04.5 LTS, aarch64 kernel 7.0.0-1018-aws | Both device matrices at `1c65f11`. Both input and rotation suites rerun at `2e2d1ea`. |

The Mac and Linux SHA-256 digests matched for SystemVersion.plist, dyld_sim
and all four dyld cache files. The main shared cache digest was
`7df7e26ca6894ff416f487734add0c5f4a4a77c94d799d3da49f6396670e2e91`.
Both native selector checks found the same 198 of 211 selectors.

| Device | Fixture outputs identical | UIKitTemplate before / after | SandboxDemo before / after | Input and rotation |
|---|---:|---:|---:|---|
| iPhone 15 Pro | 10/10 | 100% / 100% | 96.9118% / 96.9105% | 2/2 passed |
| iPad Pro 11-inch (M4) | 10/10 | 100% / 100% | 96.3700% / 96.3700% | 2/2 passed |

Percentages count identical pixels in the full-screen comparison crops.
The counter tap changed both the native and Sable screens on each device.
On the iPad, Sable also rendered SandboxDemo in 412×1210 and 320×1210
point windows. In each window the tap changed the counter area. The native
screenshots cover full screen only.

The first iPad rotation check reached 1210×834 points in landscape. Its
phone-derived tap at y=396 landed on white background. The blue increment
button occupied y=444–502. The recheck tapped the displayed button and
verified a redraw in both landscape orientations and a return to portrait.

The initial compile used a c8g.2xlarge. The same instance and volume
then ran the rows sequentially as a c8g.large with two CPUs, 3,891,192 KiB
of guest memory and no swap. Matrix plus input took 136 seconds for the
phone and 160 seconds for the iPad on the first pass. The two-vCPU rebuild
took 60 seconds and each input and rotation recheck took 41 seconds. The
guest recorded zero OOM kills. EC2 confirmed termination and deletion of the
temporary data volume at 06:03 UTC on December 1.

## Coverage of the installed builds

The EC2 Mac reported six distinct builds, four with an iPad device type.
The primary EC2 Linux run above covers both 23F77 rows. A later run at
`78c399f` covers the other five builds on EC2 Linux. [Eight device rows and
their native references](2026-12-01-ec2-installed.md)

| Build | Phone | iPad Pro 11-inch (M4) |
|---|---|---|
| 26.5 23F73 | iPhone 15 Pro | Supported |
| 26.5 23F77 | iPhone 15 Pro | Supported |
| 27.0 24A434 | iPhone 15 Pro | Supported |
| 27.1 24A94425 | iPhone Duo | No supported iPad type |
| 27.2 24B8117 | iPhone 15 Pro | Supported |
| 27.2 24B91016s | iPhone Duo | No supported iPad type |

The [earlier EC2 nightly](nightly/2026-11-30.md) covers phone rows for the
five other builds at `7776b72`. The interrupted `115f47a` run preserved
three rows with 97 matching file checksums: 23F73 phone and iPad, and
24A434 phone. The 23F73 iPad passed both window widths. That run left no
end-to-end summary or completed versions snapshot. A cold-versus-restored
nightly timing remains unmeasured.

### Workstation prechecks

The eight rows below used an Apple M3 Max running macOS 26.6.2 (25G83)
for the native reference, and Debian 12 arm64 in OrbStack on the same Mac
for Sable (Linux 7.0.14-orbstack-00380-ga7e0a2dc9535). The engine, daemon,
agent and fixture sources were identical from merge `4bd943f` through
`2e2d1ea`. Input used the visible-card order from `95a08d6`. The three iPad
suites and the 23F73 phone recheck also used the landscape-button test
from `2e2d1ea`. Each row matched all ten fixture outputs and passed both
input tests. All three iPads rendered and responded in both window sizes.

| Build | Device | UIKitTemplate before / after | SandboxDemo before / after |
|---|---|---:|---:|
| 23F73 | iPhone 15 Pro | 100% / 84.5595% | 96.9118% / 96.9105% |
| 23F73 | iPad Pro 11-inch (M4) | 100% / 100% | 96.3700% / 96.3700% |
| 24A434 | iPhone 15 Pro | 100% / 100% | 98.8531% / 98.8519% |
| 24A434 | iPad Pro 11-inch (M4) | 100% / 100% | 97.9930% / 97.9930% |
| 24A94425 | iPhone Duo | 98.8646% / 98.8646% | 94.5992% / 94.5978% |
| 24B8117 | iPhone 15 Pro | 100% / 100% | 98.8531% / 98.8519% |
| 24B8117 | iPad Pro 11-inch (M4) | 100% / 100% | 97.9930% / 97.7782% |
| 24B91016s | iPhone Duo | 98.8572% / 98.8572% | 94.5865% / 94.5851% |

The 23F73 phone's full qualification command returned FAIL. Its native
UIKitTemplate after-tap screenshot contained a “Ready for Apple
Intelligence” notification. An independent 23F73 device repeated the
same tap. Its after-tap crop matched Sable's saved frame pixel for pixel.

On 24B91016s the first native bridge fixture exited with “no peer”. A
successful native retry printed all 66 lines, identical to Sable with its
peer configured. The matrix now checks the native exit status before
accepting fixture output.
