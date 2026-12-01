# Popular open-source apps through `sable build` (2026-11-30)

Six widely used open-source iOS apps, cloned at their default branch head (revision below) and built
with `sable build` on a dedicated clean Graviton (c8g.4xlarge, the sable-build image from this
branch, iOS 27.2 SDK). Candidates for the runtime-compatibility corpus; each has a checked-in
`.xcodeproj`. Setup steps are the projects' own (README), where they apply on Linux.

| App | Revision | Licence | Setup | `sable build` | What stops it |
|---|---|---|---|---|---|
| [IceCubesApp](https://github.com/Dimillian/IceCubesApp) (SwiftUI, 20+ local and remote packages, SwiftData, async/await) | 98098b9c4b59 | AGPL-3.0 | `cp IceCubesApp.xcconfig.template IceCubesApp.xcconfig` | **builds** (76 s, one system-color warning) | the build run exposed a missing SwiftData app group. With per-phone app groups, the same revision now loads server details and public conversations. [Runtime results](../../docs/support-matrix.md#app-compatibility) |
| [NetNewsWire](https://github.com/Ranchero-Software/NetNewsWire) (UIKit, ObjC + Swift, 15 local packages, dynamic library products) | 43964754dcab | MIT | `buildscripts/gyb.py` generates `SecretKey.swift` | **builds** (49.73 s, four system-color warnings) | the Linux-built app at `46402cd` opens populated Feeds and All Unread on both Apple’s iOS 27.2 Simulator and Sable on Linux arm64. [Fresh-install check](#netnewswire-default-feed-import) |
| [mastodon-ios](https://github.com/mastodon/mastodon-ios) (UIKit, Core Data, Combine) | f3dc8d37ad81 | GPL-3.0 | - | **builds** (182.24 s, two intent-related extensions skipped) | opens the welcome screen and Learn more sheet on Sable. [Screenshots](#mastodon-welcome-screen) Apple’s iOS 27.2 Simulator installs the clean and incremental Linux builds with the SDWebImage privacy manifest fix. [Install check](#mastodon-package-install-on-apple-simulator) |
| [wikipedia-ios](https://github.com/wikimedia/wikipedia-ios) (UIKit, Core Data, binary xcframework) | 18bc98d389ea | MIT | `scripts/setup_bundle_id ci` | builds `WMFData`, including the generated `CDPage` | `WMFComponents` requires `TipKitMacros.ParameterMacro` |
| [pocket-casts-ios](https://github.com/Automattic/pocket-casts-ios) (UIKit + SwiftUI, Firebase binary frameworks) | ddee3e46be32 | MPL-2.0 | - | passes package compilation | the watch target lists two missing generated files, `DerivedSources/ApiCredentials.swift` and `podcasts/Strings+Generated.swift` |
| [DuckDuckGo iOS](https://github.com/duckduckgo/iOS) | 7b3f6010d27a | Apache-2.0 | - | resolve | lottie-spm's manifest: `#if os(Linux) #error("Linux is currently not supported")`; manifests are evaluated on the build host |

Fixed on the way (each found by one of these apps):

- system-library packages (`#if os(Linux)` + pkg-config) compiled against the Linux host's libxml2:
  SwiftPM now gets pkg-config files describing the SDK's libxml2, sqlite3 and zlib (mastodon);
- local packages inside file-system-synchronized folders were not found (NetNewsWire);
- package products whose names a manifest computes in Swift were not found: manifests are now
  evaluated with `swift package dump-package` when the text has no match (Pocket Casts);
- package products named without a package that come from a remote package: resolved against the
  project's remote packages, as Xcode does (DuckDuckGo);
- a missing `.xcconfig` now says which file and points at its template (IceCubesApp, wikipedia);
- SwiftData `@Model` on `public`/`package` classes (IceCubesApp);
- `#Predicate`/`#Expression` expanded to Linux's `FoundationEssentials`: swift-foundation's
  FoundationMacros, built for Apple's Foundation, now expand them as Xcode does (IceCubesApp);
- C targets' include directories passed as `-Xcc -I -Xcc DIR` were dropped from the app compile
  (IceCubesApp, swift-cmark);
- HEIC images in asset catalogs (IceCubesApp);
- symbol templates with only S-scale glyphs (variable templates) and editor attributes in their
  paths (IceCubesApp);
- dynamic library products SwiftPM links itself: upstream ld64.lld and clang's simulator runtime
  (NetNewsWire); `unzip` and `dsymutil` in the image (wikipedia, Pocket Casts, NetNewsWire);
- Xcode header maps: the project's headers by bare name in bridging headers (NetNewsWire).

The clean rerun at `c44bead` used a fresh derived-data directory for each app and reused the host SDK and module cache.
Mastodon's localization bundle contains compiled English string tables. Its Core Data bundle
contains `CoreData.momd`. Its asset bundle includes a 61,400-byte regular font file.
A standalone SwiftPM app with an undeclared string catalog looked up
a translated value with `Bundle.module` and presented a frame on Sable's iOS 27.2 runtime.

NetNewsWire's `Main.storyboardc` contains `RootSplitViewController.nib`. The three child
controllers, their titles and the split settings matched the corresponding keys from ibtool.

An earlier NetNewsWire run needed `--clean` after adding a file to a local package.

## Catalog color comparison

Mastodon and NetNewsWire were rebuilt on Linux at `c56bb81` using the same app revisions
as the table. For the color comparison, Xcode 27.2 compiled each original catalog.
The Linux compiler also compiled a small catalog containing the two staged color sets and
their original group hierarchy. UIKit loaded each catalog on Apple's iOS 27.2 Simulator.

| Lookup | Light appearance | Dark appearance |
|---|---|---|
| Mastodon, `Theme/system/navigation.bar.background` | sRGB 0.976 on each RGB channel, alpha 0.94 | sRGB 0.114 on each RGB channel, alpha 0.94 |
| NetNewsWire, `fullScreenBackgroundColor` | Opaque white in both. Xcode retains the system color in extended gray. Sable writes a fixed sRGB white. | Both return gamma 2.2 gray with white 0 and alpha 1. |

The largest component difference after conversion to sRGB was 1.1 × 10⁻⁸.
In the earlier `c56bb81` run, the complete Mastodon catalog from the built app failed the separate `assetutil --info`
check on the size of its `RENDITIONS` page. NetNewsWire's build stopped while compiling
its symbol set, so neither full app supplied a first frame.

## Complete catalogs on iOS 27.2

The Linux image built both apps with paged BOM indexes and the NetNewsWire symbol-layout
fix. Xcode 27.2’s `assetutil --info` read the catalogs from the built apps. UIKit loaded
the same files on an iPhone 17 Pro simulator.

| Complete catalog | Result |
|---|---|
| Mastodon package | 638 renditions, including two 319-entry rendition leaves. Tree traversal verified keys, separators and sibling links. UIKit found all 97 named colors in both appearances, all 31 symbols and 47 of 49 images. The navigation bar color matched Xcode in both appearances. |
| NetNewsWire app | 140 renditions. UIKit found `markAllAsRead` as a symbol. At the default size and five explicit configurations, size, baseline and alignment insets matched Xcode. In the six 288 × 288 alpha masks, weighted overlap ranged from 99.62% to 99.999%. |

Mastodon still has catalog differences. UIKit returned nil for `Asset/emptyStateMastodon`
and `Asset/donationThankYou`. The dark `Colors/accent` value differed. Point sizes
matched Xcode for 45 of 49 images and none of the 31 symbols under the default lookup.
The Xcode reference had 750 renditions.

Earlier dependency test runs failed an existing assertion that expected `COLR` immediately
after the CSI header. The corrected test checks the on-disk `RLOC` tag after the two tagged
values. The combined AssetKit suite passed all 46 tests.

## Launches of the Linux-built apps

The final Linux arm64 image used builder commit `0fa0006`, SDK 27.2 (24B8118) and
fresh derived-data directories. The compatibility host ran the unedited products on
an iPhone 17 Pro profile with the imported iOS 27.2 runtime (24B8117). On the same
runtime a second signed app read the first app’s shared file and suite preference (42).

- **Mastodon** passed the navigation-color lookup once Sable filled in the bundle
  identifier missing from SwiftPM’s localization-only plist. The launch then faulted at
  address zero (exit 139). The stack runs through UIKit’s motion-effect engine,
  `-[BLSDisplayReference encodeWithXPCDictionary:]`, `xpc_dictionary_set_string`,
  `xpc_string_create` and `strdup`. The build omitted MastodonIntent and WidgetExtension
  because their generated intent types were unavailable.
- **NetNewsWire** stopped in WebKit’s `API::createExtension + 332` (SIGTRAP, exit 133)
  during `ContentRuleListStore::compileContentRuleListFile`. The log also records
  `sandbox_extension_issue_file` returning 78 for the app and WebKit GPU directories.

Both device records from that run reported zero frames. Stack symbols
were resolved with Apple’s matching simulator shared cache. The launch binary on
`graviton-clean-compat` was `/lab/target/release/sable`, SHA-256
`567e547ec7cbcdb0df3e7db20da14a42a7a666999f35249f0d6489dde58aad47`.
The build, launch and runtime logs are under `/lab/fb-color-18e6/out/mastodon-final/`
and `/lab/fb-color-18e6/out/nnw-final/` on that host.

### Mastodon welcome screen

Sable `5802fbd` launched the same Linux-built Mastodon app (`f3dc8d37ad81`,
builder `0fa0006`) on an iPhone 17 Pro with iOS 27.2 (24B8117) on Graviton.
The installed Mastodon executable matched the preserved product, SHA-256
`a8507afee55470f2e6b07af7aed336d05669f0127a2de5ef2c0286b6b5553b2b`.

A UIKit app added a horizontal `UIInterpolatingMotionEffect` to a visible view
on both Sable and Apple's Simulator. During startup, BacklightServices read
the display ID, connection seed and name from the Core Animation display.
The aggregate display used a separate reference in all three runs.

| Built-in display | Display ID | Connection seed | Name | Encoded reference ID | Encoded logging name |
|---|---:|---:|---|---|---|
| Apple Simulator | 1 | 1 | LCD | `0x100000001` | LCD |
| Original Sable agent | 1 | 0 | nil | `0x100000000` | nil (exit 139) |
| Fixed Sable agent | 1 | 1 | LCD | `0x100000001` | LCD |

Supplying the display name alone allowed Mastodon to launch. Matching the
connection seed also gave UIKit the same reference ID as the Simulator.
On both systems, the separate FrontBoard display identity reported seed 0.

Tapping **Learn more** at (100, 814) advanced the settled welcome screen from
frame 11 to frame 22 and opened the **Welcome to Mastodon** sheet.
The welcome screen showed a distorted wordmark and black areas in its illustration.
Apple’s Simulator rejected the same app at installation because
`SDWebImage_SDWebImage.bundle/PrivacyInfo.xcprivacy` points outside the bundle.
The Simulator comparison above used the UIKit motion-effect app.
[Welcome screen](shots/Mastodon-welcome.png) · [After tapping Learn more](shots/Mastodon-learn-more.png)

InputLab now adds the same kind of motion effect to its draggable card. The
original agent crashed before its first frame with that fixture. The fixed agent
passed the input/render assertions in
[`real_runtime_apps_render_and_take_input_through_sabled`](../../modules/sable/tests/real_input.rs)
with the existing runtime registration and a reserved daemon port. These cover
the SwiftUI counter redraw and stream, text submission, pan, long press, pinch,
background and foreground transitions, and software and hardware keyboard modes.

### Mastodon package install on Apple Simulator

The follow-up launch check used the unedited Linux product from builder `0fa0006`
and Mastodon `f3dc8d37ad81`. It launched on Sable after the display-reference fix.
On Apple’s iOS 27.2 Simulator, `simctl install` rejected the bundle with
`IXUserPresentableErrorDomain` code 1 (invalid symlink), before a native frame could be captured.

In the original product, `SDWebImage_SDWebImage.bundle/PrivacyInfo.xcprivacy`
points to `../../WebImage/PrivacyInfo.xcprivacy`. From the symlink’s directory this
resolves to `WebImage/PrivacyInfo.xcprivacy` beside `Mastodon.app`. That target is missing.
Builder `b708da1` uses SwiftPM’s copy plan to resolve the file inside its source
package before staging. Normal `simctl install` returned 0 for both the incremental
and clean Linux products on an iPhone 17 Pro (iOS 27.2, 24B8117). The installed
app, NotificationService, ShareActionExtension and OpenInActionExtension each
contained a regular 599-byte manifest matching SDWebImage 5.21.7's source file.

### NetNewsWire default feed import

On a fresh iPhone 17 Pro simulator (iOS 27.2, 24B8117), the unmodified Linux
build of NetNewsWire `43964754dcab` imported its default feeds under “On My iPhone”.
Tapping All Unread showed 405 unread articles. The same process presented both screens.

Earlier Linux products crashed at `Shared/Assets.swift:43` while looking up
`nnwFeedIcon`. Their catalogs contained the 1024 × 1024 bitmap at 1×, but
the lookup descriptor advertised only 2×. Changing that descriptor alone
restored UIKit lookup. Builder `46402cd` records the scales of the actual
renditions. UIKit resolved the corrected icon at 1×, matching Xcode. All
1,048,576 alpha values matched, and the largest RGB channel difference was 1/255.

On the local Linux arm64 VM, Sable engine and agent `84d815e` ran the same
executable and asset catalog on a fresh iPhone 17 Pro with runtime 24B8117.
Frame 1 showed Feeds. With networking enabled, the app imported all ten bundled
subscriptions and stored 422 articles. A tap on All Unread settled on frame 43
with 405 unread. The screenshot and PID were unchanged six seconds later.
The inessential feed’s icon was blank. A separate fresh offline install showed
the default feed names and opened All Unread with zero stored articles.

### Mastodon welcome artwork at 3×

Builder `510614e` compiled the full MastodonAsset catalog from Mastodon
`f3dc8d37ad81` on Linux arm64. The comparison used the same Linux-built
Mastodon.app from `b708da1` for each run. Of 3,459 bundle paths, only
`MastodonSDK_MastodonAsset.bundle/Assets.car` changed. The control used
Xcode 27.2 actool on the same catalog source.

In a light-mode 3× iPhone 17 Pro scene, UIKit selected the same dimensions,
scale and premultiplied alpha for the wordmark and all seven illustration
layers. All 10,589,778 illustration alpha values matched actool. The cloud
base matched in every RGBA channel. Across the other six layers the largest
premultiplied RGB difference was 1/255.

The 897 × 231 wordmark comes from a PDF. Its decoded alpha matched every
sample of Linux’s staged Poppler raster. Compared with actool, 3,492 of
207,207 alpha samples differed, by at most 27/255. The largest premultiplied
RGB difference was 21/255. At `3a2e005` UIKit already selected the correct
3× scale, but the payload marked transparent bitmaps opaque and the recorded
stride exceeded the stored row length. For the wordmark it advertised 3,600
bytes for a 3,588-byte row. The corrected writer derives opacity from the
pixels and records the stored stride.

On Apple Simulator and local Linux arm64 Sable (engine and agent `84d815e`),
both catalogs displayed the wordmark and illustration. Tapping Learn more
opened “What are servers?” on each. The corrected Sable app presented its
welcome screen on frame 1 and settled on frame 17 after the tap. Both
runtimes used iOS 27.2 build 24B8117.

## NetNewsWire offline launch

Builder `b6791bd` compiled the storyboard toolbar connections and collection section
header used by NetNewsWire `43964754dcab`. On Graviton, runtime `c90abd4` handled the
read-only memory entries WebKit requested for its compiled rules and user script.
The unedited bundle ran on the iPhone 17 Pro profile with iOS 27.2 (24B8117) and
networking disabled. Feeds appeared 3.006 seconds after agent start. A tap on
All Unread presented 17 frames and settled on frame 19. Six seconds later the same
process still showed the timeline and Search Articles field. One section heading
displayed the literal `%#@value@` on both Sable and Apple’s Simulator.

At builder `6cce67c`, the Linux-built product displayed “On My iPhone” on Apple’s
iOS 27.2 Simulator in en_US. The empty-account test set `firstRunDate` to skip
the default feed import. A fresh populated install with either Linux-built product
stopped in `Shared/Assets.swift` when `nnwFeedIcon` could not be loaded. The
full Xcode build opened the populated feed list on the same simulator.
