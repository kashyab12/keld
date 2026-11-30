# Popular open-source apps through `sable build` (2026-11-30)

Six widely used open-source iOS apps, cloned at their default branch head (revision below) and built
with `sable build` on a dedicated clean Graviton (c8g.4xlarge, the sable-build image from this
branch, iOS 27.2 SDK). Candidates for the runtime-compatibility corpus; each has a checked-in
`.xcodeproj`. Setup steps are the projects' own (README), where they apply on Linux.

| App | Revision | Licence | Setup | `sable build` | What stops it |
|---|---|---|---|---|---|
| [IceCubesApp](https://github.com/Dimillian/IceCubesApp) (SwiftUI, 20+ local and remote packages, SwiftData, async/await) | 98098b9c4b59 | AGPL-3.0 | `cp IceCubesApp.xcconfig.template IceCubesApp.xcconfig` | **builds** (39.5 s, no warnings) | launches on Sable, then SwiftData stops: "Unable to find App Group Container in Entitlements" (runtime: app group containers) |
| [NetNewsWire](https://github.com/Ranchero-Software/NetNewsWire) (UIKit, ObjC + Swift, 15 local packages, dynamic library products) | 43964754dcab | MIT | `buildscripts/gyb.py` generates `SecretKey.swift` | compiles and links | storyboard `splitViewController` scene (NIB compiler gap) |
| [mastodon-ios](https://github.com/mastodon/mastodon-ios) (UIKit, Core Data, Combine) | f3dc8d37ad81 | GPL-3.0 | - | packages | Xcode-only package resource rules: string catalogs not declared as resources, so no `Bundle.module` |
| [wikipedia-ios](https://github.com/wikimedia/wikipedia-ios) (UIKit, Core Data, binary xcframework) | 7303093a5cc4 | MIT | `scripts/setup_bundle_id ci` | packages | Xcode-only package resource rules: a Core Data model in a package with generated classes (`CDPage`) |
| [pocket-casts-ios](https://github.com/Automattic/pocket-casts-ios) (UIKit + SwiftUI, Firebase binary frameworks) | ddee3e46be32 | MPL-2.0 | - | packages | Xcode-only package resource rules: an ObjC package target's Core Data model (`SWIFTPM_MODULE_BUNDLE`) |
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

Open build gaps, by how many of these apps they stop:

1. Xcode-only resource rules for Swift packages (3 apps): Xcode treats string catalogs, Core Data
   models (with generated classes), asset catalogs, storyboards and xibs in a package target as
   resources even when undeclared; `swift build` (on macOS too) does not, so such packages build
   only in Xcode. Needs sable to apply those rules itself (or a SwiftPM with Xcode's file rules)
   and generate Core Data classes for package models.
2. Manifests that refuse Linux (1 app): evaluated on the build host, `#if os(Linux)` is true.
3. `splitViewController` storyboard scenes (1 app).
4. After a file is added to a local package, the incremental package build stayed stale until
   `--clean` (seen once with NetNewsWire's generated SecretKey.swift).
