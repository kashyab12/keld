# Popular open-source apps through `sable build` (2026-11-30)

Six widely used open-source iOS apps, cloned at their default branch head (revision below) and built
with `sable build` on a dedicated clean Graviton (c8g.4xlarge, the sable-build image from this
branch, iOS 27.2 SDK). Candidates for the runtime-compatibility corpus; each has a checked-in
`.xcodeproj`. Setup steps are the projects' own (README), where they apply on Linux.

| App | Revision | Licence | Setup | `sable build` | What stops it |
|---|---|---|---|---|---|
| [IceCubesApp](https://github.com/Dimillian/IceCubesApp) (SwiftUI, 20+ local and remote packages, SwiftData, async/await) | 98098b9c4b59 | AGPL-3.0 | `cp IceCubesApp.xcconfig.template IceCubesApp.xcconfig` | **builds** (76 s, one system-color warning) | the build run exposed a missing SwiftData app group. With per-phone app groups, the same revision now loads server details and public conversations. [Runtime results](../../docs/support-matrix.md#app-compatibility) |
| [NetNewsWire](https://github.com/Ranchero-Software/NetNewsWire) (UIKit, ObjC + Swift, 15 local packages, dynamic library products) | 43964754dcab | MIT | `buildscripts/gyb.py` generates `SecretKey.swift` | compiles the three-column storyboard and decodes the grayscale color | the symbol compiler reports no paths for the Regular-M glyph in `markAllAsRead2.svg`. The build stops before launch. |
| [mastodon-ios](https://github.com/mastodon/mastodon-ios) (UIKit, Core Data, Combine) | f3dc8d37ad81 | GPL-3.0 | - | **builds** (209 s, two intent-related extensions skipped) | exits before the first frame while looking up `Theme/system/navigation.bar.background`. The full catalog contains the qualified name, but Apple’s `assetutil` rejects its rendition index (638 entries in a page with capacity 510). |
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
The complete Mastodon catalog from the built app failed the separate `assetutil --info`
check on the size of its `RENDITIONS` page. NetNewsWire's build stopped while compiling
its symbol set, so neither full app supplied a first frame.
