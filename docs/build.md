# Building iOS apps on Linux: `sable sdk` and `sable build`

`sable build` turns a real iOS project into a signed iOS Simulator app
(`arm64-apple-ios-simulator`) on Linux, with no Mac. The same `.app` runs on
Sable and, unchanged, on Apple's Simulator. It reads SwiftPM packages,
`.xcodeproj` and `.xcworkspace` projects (schemes, targets, build settings,
Swift package dependencies, storyboards, xibs, asset catalogs, string
catalogs) and runs open tools only. Apple's SDK comes from your own Xcode via
`sable sdk import`.

Code: [`modules/sable-build`](../modules/sable-build). Corpus results:
[evidence/build/RESULTS.md](../evidence/build/RESULTS.md).

## Quick start

```sh
# The build image: open-source Swift 6.4, upstream LLVM lld, the macro plugin
# server, the asset catalog compiler and `sable`. No Apple files inside.
docker build -f modules/sable-build/Dockerfile -t sable-build .

# Once: import the iPhoneSimulator SDK from your Xcode.app (or an Xcode .xip).
docker run --rm -v /path/to/Xcode.app:/xcode:ro -v sable-home:/root/.sable sable-build \
  sable sdk import /xcode --accept-apple-license

# Build any project directory (or .xcworkspace / .xcodeproj / Package.swift).
docker run --rm -v sable-home:/root/.sable -v "$PWD":/work sable-build \
  sable build . -o out
#   built com.example.MyApp (MyApp, Debug arm64) in 41.9s
#     /work/out/MyApp.app
```

Then `sable build --run` (or `sable run out/MyApp.app`) installs and launches
it on a Sable phone; on a Mac, `sable build --simulator` runs it on Apple's
Simulator instead. Agents use the MCP tools `build` and `build_and_run`.

```text
sable sdk import XCODE [--accept-apple-license] [--reference] [--id ID]
sable sdk ls | rm ID
sable build [PATH] [--scheme S] [--target T] [--configuration Debug|Release] [--sdk ID]
                   [-o DIR] [--derived-data DIR] [--clean] [-j N] [--skip-scripts] [-v] [--json]
                   [--list]                      schemes, targets, configurations
                   [--run [-d DEVICE] [--engine E]]
                   [--simulator [UDID]]          (macOS) Apple's Simulator
sable ibtool --compile OUT [--module M] FILE.storyboard|FILE.xib
```

`--json` prints one document (the `.app` path, bundle id, build time,
warnings) or a structured error. Exit status: 0 ok, 1 error (the compiler's
own diagnostics are in the message), 2 usage, 3 not supported.

## `sable sdk import`

Copies only what an open-source toolchain needs from your Xcode into the
shared Apple asset store (`$SABLE_HOME/apple`, the same store `sable runtime
import` uses; see [cli.md](cli.md)):

```
$SABLE_HOME/apple/sdks/iphonesimulator-27.2-24b8118/
  sdk.json               id, SDK version and build, Xcode version, Swift interface compiler, source, mode
  NOTICE.txt             where the files came from and the licence notice
  iPhoneSimulator.sdk/   Platforms/iPhoneSimulator.platform/Developer/SDKs (headers, .tbd stubs, .swiftinterface)
  usr/lib/swift/         toolchain resources: apinotes, iphonesimulator/ (compatibility libraries;
                         prebuilt-modules left out), clang -> ../clang/21
  usr/lib/clang/21/      clang builtin headers and lib/darwin/*iossim* runtime archives
```

That is 268 MB for Xcode 27.2, imported in about 4 s from a mounted
Xcode.app. The import then compiles the SDK's Swift modules once (below);
`--no-prebuild` skips that, and `sable sdk prebuild [ID]` runs it again. A
`.xip` is expanded first (`xip` on macOS, `xar`+`pbzx`+`cpio` on
Linux). `--reference` records paths into an Xcode.app instead of copying. No
compiler, linker, actool, ibtool or macro plugin is taken from Xcode.

Licence: the import is gated by `--accept-apple-license` (or
`SABLE_ACCEPT_APPLE_LICENSE=1`), recorded once for every Apple import. Sable
ships no Apple files; nothing under `$SABLE_HOME/apple` is committed, baked
into an image or uploaded. Running Apple's SDK on non-Apple hardware is the
user's call under their Xcode licence.

### Prebuilt SDK modules

The SDK ships its Swift modules as `.swiftinterface` text. Xcode also ships
them precompiled for its own compiler (`prebuilt-modules`), which an
open-source compiler cannot load, so without a replacement every project's
first build compiled SwiftUI, Foundation and the rest from their interfaces,
and again for every deployment target (the implicit module cache is keyed by
it). `sable sdk import` compiles all of them once (`swiftc -frontend
-compile-module-from-interface`, dependencies first, one job per core,
fewer when memory is short) into `$SABLE_HOME/build/PrebuiltModules-<sdk>-<key>`,
keyed by SDK and compiler like the module cache beside it; builds pass it as
`-prebuilt-module-cache-path`, and the compiler loads those modules for any
deployment target. It is derived on the user's machine from their own SDK,
never shipped. iOS 27.2: 263 of 266 modules (the three left out are private
modules nothing public imports) in 57-60 s on a 16-core Graviton.
`sable build` runs it first when it is missing (an older store, a new
compiler).

## How a build works

1. **Detect** the input: a `.xcworkspace` (one that lists projects), a
   `.xcodeproj`, a `Package.swift`, or a folder of Swift sources, as
   `xcodebuild` would pick it.
2. **Choose** the scheme (`--scheme`, else the only scheme that runs an app,
   else the scheme named after the only app target; Xcode's per-target
   autocreated schemes also work) and its configuration (the scheme's launch
   configuration, else Debug), then the target graph: explicit dependencies
   plus targets whose products are linked or embedded, in dependency order.
3. **Settings**: project and target configurations with their `.xcconfig`
   files, `$(inherited)`, conditional keys (`[sdk=iphonesimulator*]`,
   `[arch=arm64]`, `[config=…]`), `$(VAR:modifier)` (c99extidentifier,
   rfc1034identifier, lower, upper, identifier, quote, base, file, dir,
   default=…), and Xcode's defaults for the settings the build reads.
4. **Swift packages**: a generated wrapper package depends on every package
   product the graph uses (remote requirements as written in the project,
   pinned by the project's `Package.resolved`; local packages by path), and
   SwiftPM's native build system cross-compiles its closure for the
   simulator. The app compiles against the resulting modules (search paths,
   clang module maps and package macro plugins taken from SwiftPM's own
   compile command) and links the package objects directly, as Xcode does.
   Sable discovers asset catalogs, string catalogs, storyboards, xibs and Core
   Data models in package targets, including undeclared resources. It generates
   Swift classes for models with code generation enabled, including models in
   processed resource folders. Each package's compiled resources ship in its
   SwiftPM bundle, where the package can load them using `Bundle.module`. Binary `.xcframework`s are linked and, when
   dynamic, embedded.
5. **Per target**: run-script phases before sources; generate asset symbols
   (`GeneratedAssetSymbols.swift`); `swiftc` (batch + incremental with an
   output file map, or whole-module for Release) with the flags Xcode passes
   (`-default-isolation=MainActor`, upcoming features, approachable
   concurrency, compilation conditions, bridging header, `-emit-objc-header`,
   module emission for frameworks); `clang` for C, Objective-C and C++;
   link with `ld64.lld` (rpaths, frameworks phase, `OTHER_LDFLAGS`,
   simulated entitlements in `__TEXT,__entitlements` and `__ents_der` as
   Xcode does for the simulator).
6. **Bundle**: process Info.plist (`INFOPLIST_FILE` with `$(VAR)` expansion,
   `GENERATE_INFOPLIST_FILE` keys from `INFOPLIST_KEY_*`, scene manifest and
   launch screen generation, the platform keys every simulator build has),
   compile and copy resources, embed frameworks and extensions (copy-files
   phases), and sign ad hoc, inner code first.

SwiftPM app packages and source folders go through the same steps via a
generated project in the derived-data directory. Derived data lives in
`$SABLE_HOME/build/<project>-<hash>`; the SDK module cache is shared per SDK
and toolchain, so only the first build of a session pays for compiling
SwiftUI's interfaces.

### Toolchain

| Tool | Where it comes from | Notes |
|---|---|---|
| `swiftc`, `swift`, `clang` | the open-source Swift toolchain for Linux (swift.org 6.4.x for the iOS 27 SDK) | `$SABLE_SWIFT` or PATH. The SDK's Swift interfaces must come from the same Swift minor version; `sable build` refuses a mismatch with the versions named. |
| `ld64.lld` | upstream LLVM lld (apt.llvm.org `lld-21`) | `$SABLE_LD64`, the tools directory, or PATH. The Swift toolchain's own lld is rejected: swiftlang's fork deliberately refuses every Apple platform (`lld/MachO/InputFiles.cpp`, `checkCompatibility`). |
| `libtool`, `lipo` | LLVM (`llvm-libtool-darwin`, `llvm-lipo`) on a private PATH | SwiftPM requires them for Apple targets. |
| Macro plugin server | [OpenAppleMacros](https://github.com/xtool-org/OpenAppleMacros) (MIT), pinned | Passed as `-external-plugin-path`. |
| Asset catalog compiler | `sable-actool`: a small CLI over [AssetKit](https://github.com/xtool-org/AssetKit) (MIT), pinned, with [one patch](../modules/sable-build/tools/patches/assetkit-color-rendition.patch) | |
| Storyboard/xib compiler, signer, Info.plist, string catalogs | this crate | std-only Rust |

Three things the macOS-hosted Swift driver does by default and the
Linux-hosted one does not had to be supplied explicitly: Darwin cross-import
overlays (`-Xfrontend -enable-cross-import-overlays`, without which
`_MapKit_SwiftUI`, `_PhotosUI_SwiftUI` and friends are missing), the
toolchain resource directory from the SDK store, and SwiftPM's native build
system (`--build-system native`: SwiftPM 6.4's default Swift Build engine
needs Xcode's platform definitions).

## Replacements for Xcode's closed tools

### Interface Builder (ibtool): storyboards and xibs

An original compiler (`modules/sable-build/src/nib`) writes the binary
NIBArchive format UIKit loads, with ibtool's layout: a xib becomes one `.nib`;
a storyboard becomes a `.storyboardc` with one nib per view controller that
can be instantiated on its own (the initial one, those with a storyboard
identifier, segue destinations), controllers reached only by relationship
segues embedded in their parent's nib, one nib per controller view loaded with
the controller as File's Owner, cross-nib references through
`UpstreamPlaceholder-N` proxies, segue templates, prototype cells as nested
nibs, static cells inline in the table's nib, storyboard references, and the
Info.plist mapping identifiers to nib names (and references to other
storyboards). What each element
encodes to was taken from ibtool's own output (Xcode 27.2), read with an
original NIBArchive reader, and is checked by loading on Apple's Simulator:
the corpus storyboards render identically.

Supported:

- Documents: iOS storyboards and xibs (File's Owner, First Responder and
  custom placeholders; top-level views, gesture recognizers, bar button
  items, custom objects).
- Controllers: view, table view, collection view, navigation (bar, toolbar,
  large titles, hidden bars), tab bar and split view controllers (two or three
  columns, display mode and split behavior). Navigation items (title,
  prompt, left/right/back bar button items, large title mode); tab bar items
  (title, image, selected image, system items, badge).
- Storyboard references (`viewControllerPlaceholder`): to another
  storyboard's initial controller or to one by identifier, as a tab, a
  navigation root or a segue destination. ibtool's encoding: a
  `UIStoryboardViewControllerPlaceholder` where the controller would be, and
  `UIViewControllerIdentifiersToExternalStoryboardReferences` in the
  storyboard's Info.plist, which UIKit follows at runtime.
- Segues: relationship (root, view controllers), show, show detail, push,
  presentation and popover (presentation and transition styles, animates),
  embed (container views), custom (segue class); triggered from controls,
  table/collection cells, bar button items, gesture recognizers, or manually.
- Views: view, container view, label, button (legacy per-state titles, images,
  background images, colours, fonts; and `buttonConfiguration` styles plain,
  gray, tinted, filled, borderless, bordered, borderedTinted,
  borderedProminent with title, subtitle, image, padding, placement, corner
  style, size, base colours), image view, stack view, scroll view, table view
  (plain, grouped, inset grouped; prototype cells with content view, styles,
  accessories, selection; static cells in sections with header and footer
  titles and row heights, archived as ibtool does: a `UITableViewDataSource`
  of sections and rows behind the controller's `staticDataSource` outlet,
  cells inline, cell-triggered segues and outlets into cells; styled cells'
  own labels as `UITableViewLabel`s that the cell lays out), collection view (flow layout: item size, spacing,
  scroll direction, insets, estimated size; prototype cells), text field,
  text view, switch, slider, stepper, segmented control, activity indicator,
  progress view, page control, navigation bar, toolbar, tab bar, search bar,
  plus date picker, picker view, visual effect view, map view and web view
  with their defaults.
- Attributes: frame, autoresizing mask, translatesAutoresizingMaskIntoConstraints,
  content mode, clipping, alpha, hidden, opaque, tag, interaction flags,
  background and tint colours, content hugging and compression resistance,
  layout margins flags, custom classes and modules (Swift name mangling),
  user-defined runtime attributes (boolean, number, string, localized string,
  colour, image, point, size, rect, range, nil), accessibility identifier,
  label, hint and element flag, text input traits.
- Auto Layout: constraints with every attribute (including margins and
  baselines), relation, multiplier (also `a:b`), constant, priority and
  identifier; the safe area, keyboard and scroll view content/frame layout
  guides (identifiers, flags and system constraints as ibtool writes them).
- Connections: outlets, outlet collections, actions with every control event.
- Colours: system colours, asset catalog colours (with fallback components),
  sRGB, Display P3, calibrated RGB and white, device and gamma-2.2 gray,
  converted the way Interface Builder stores them.
- Fonts: system font in every weight, bold and italic system, text styles,
  custom fonts by name.
- Strings: storyboard strings are archived as localizable strings with
  ibtool's keys (`<object id>.<property>`).

Not supported (reported as an error naming the element):

- custom collection view layout classes in the storyboard, page
  view, AVKit and SwiftUI hosting controller scenes, view controllers inside
  xibs, unwind segues (skipped with no template);
- attributed strings (their plain characters are used), symbol image
  configurations, trait variations (`variation` blocks) and size classes
  beyond the base values, per-language storyboard localisation from
  `.strings` files (Base is compiled; the `.strings` files are copied), and
  IB-specific settings of date pickers, map views, web views and visual effect
  views (they get their defaults).

The NIB files are structurally the same as ibtool's (same classes, keys and
object graph) except for object order, upstream placeholder numbering, and
fallback colour components of system colours, which UIKit does not use.

### Asset catalogs (actool)

`sable-actool` runs AssetKit, a clean-room actool (MIT), on one catalog that
merges all of a target's catalogs (as actool does), and writes `Assets.car`,
the loose app icon PNGs SpringBoard reads and the Info.plist additions
(`CFBundleIcons`, `CFBundleIconName`; `NSAccentColorName` comes from
`ASSETCATALOG_COMPILER_GLOBAL_ACCENT_COLOR_NAME`). Sable adds:

- the single-size universal 1024 pt app icon (Xcode 14+ default), expanded
  into the iPhone 60 pt @2x/@3x, iPad 76 pt @2x and 83.5 pt @2x and 1024
  marketing sizes actool derives, with an original PNG decoder and
  area-averaging resampler; app icon sets without images are left out, as
  actool leaves them out;
- a patch to the pinned AssetKit that makes named colours resolvable: the
  colour block tag on disk is `RLOC` with version 1, the CSI header has scale
  and colour space 0, a TVL with tags 1004/1006 and a bitmap count of 1, and
  the rendition key and facet carry element 85, part 217 and scale 1, as
  actool writes them. Before it, `UIColor(named:)` returned nil and the accent
  colour was ignored;
- a second patch that adds data sets (`NSDataAsset`): each file kept
  verbatim in a `DATA`-format rendition (layout 1000) with its type
  identifier, keyed like an image (element 85, part 181), with actool's
  shorter BITMAPKEYS descriptor; the type comes from Contents.json's
  `universal-type-identifier`, else from the file extension. `assetutil`
  reads it as actool's own (same type, UTI, size and digest);
- Swift asset symbols (`ColorResource`, `ImageResource`, `UIColor`, `Color`,
  `ShapeStyle` and `UIImage` extensions), generated like Xcode's
  `GeneratedAssetSymbols.swift`.

Supported: image sets (PNG at 1x/2x/3x, sRGB and Display P3, dark and light
appearances; SVG rasterised with `rsvg-convert` plus the preserved vector;
JPEG; PDF, rasterised to @1x/@2x/@3x PNGs at the PDF's page size with
poppler's `pdftocairo`, as actool does for iOS), colour sets (sRGB, Display P3 and gamma 2.2 gray,
hex or float components, light and dark appearances),
app icon sets (per-size, or single-size as above), data sets, symbol sets
(custom SF Symbols, below), and folders with
"provides namespace". Each marked folder contributes a component to the
lookup name. For example, Mastodon loads `Theme/system/navigation.bar.background`
from its package bundle. Large catalogs use paged BOM indexes for renditions,
facet names and bitmap keys. Images are stored LZFSE-compressed instead of actool's
deepmap2, which UIKit decodes the same way; a corpus image differs from
actool's in 0.05% of the screen along anti-aliased edges.

The symbol compiler reads paired and self-closing SVG paths, follows translated
groups and reads line or path guides and rectangular side bearings.

For custom SF Symbols (`.symbolset`), actool writes a
"Vector Glyph" rendition (part 59, layout 1017) holding the template's
Regular-M glyph re-normalised to an SVG cropped to its bounding box at the
17 pt reference size, with its metrics (baseline, cap line), plus the glyph
pre-rendered at 15, 17 and 20 pt in 1x/2x/3x, packed into deepmap2 atlases
behind link renditions, all keyed in a 12-attribute key format (glyph weight,
glyph size, deployment target). Tested on the Simulator: CoreUI needs the
link renditions to find a symbol at all (a catalog with the vector glyph
alone gives `UIImage(named:)` nil), but UIKit draws the vector glyph (links
pointed at the wrong atlas pixels change nothing visible) unless the metrics
advertise pre-rendered sizes, and then only at exactly those sizes. So sable
writes the same normalised SVG (byte-identical to actool's for the probes;
the path bounding box comes from an SVG path parser with Bézier extrema and
arcs), links into gray + alpha atlases compressed with LZFSE instead of
deepmap2, and advertises no pre-rendered sizes: UIKit draws every size and
weight from the vector, and SymbolShowcase matches Xcode's build (0.004%).

Not supported: preserved vector data for PDFs (they are rasterised; images
do not scale beyond 3x without loss), symbol templates' other weights and
scales (the Regular-M glyph is used; UIKit derives the rest, as for
single-glyph templates), multicolor/hierarchical symbol layers, sticker packs, image stacks and texture sets, AR resources,
per-device-class and memory/graphics-class variants beyond idiom and scale,
and alternate app icons.

### Macro plugins

In the iOS 27 SDK SwiftUI's `@State`, `@Entry` and `@Animatable` are macros
implemented by Xcode's closed `SwiftUIMacros` plugin, and `#Preview` needs
`PreviewsMacros`, so no SwiftUI app compiles on Linux without replacements.
OpenAppleMacros provides them (tracking Xcode 27.0): SwiftUI (`@State`,
`@Entry`, `@Animatable`, `@AnimatableIgnored`), FoundationModels
(`@Generable`, `@Guide`, `@SessionPropertyEntry`), and Previews (`#Preview`
and `@Previewable` expand to nothing, which is fine for a running app).
A patch adds SwiftData's
(`@Model`, `@Attribute`, `@Relationship`, `@Transient`, `@ModelActor`,
`#Index`, `#Unique`, `@Query` (declared by SwiftUI's SwiftData overlay), and the `@_PersistedProperty` /
`@_TransformablePersistedProperty` accessors `@Model` attaches), written to
expand to what Xcode 27.2's plugin produces: `-dump-macro-expansions` of
both, for models with defaults, optionals, `let`s, attributes, relationships,
transient and transformable properties, indexes and unique constraints,
non-final classes, a model actor and `@Query` with sort, filter, animation
and fetch descriptor arguments, are identical.
Observation, Foundation (`#Predicate`, `#Expression`) and Swift's own macros
come with the open-source toolchain. Package macros (swift-syntax based) are
built by SwiftPM for the host and loaded through SwiftPM's own plugin flags.

The same patch adds AppIntents' macros: `@AppIntent(schema:)`,
`@AppEntity(schema:)`, `@AppEnum(schema:)` and their deprecated
`@Assistant…(schema:)` forms (the schema conformance and name, the base
protocol when it is missing, `@Parameter()` / `@Property` on stored
properties), `@ComputedProperty`, `@DeferredProperty` and `@UnionValue`;
their expansions are identical to Xcode 27.2's for the probe types, and
StoryboardShowcase compiles `@ComputedProperty`, `@DeferredProperty` and
`@UnionValue` (the schema macros are checked by their expansions only).

Not supported: `@_ModelDelegationIntent` (internal), TipKit and
StateReporting macros; a project using them fails to compile with the
compiler's "plugin not found" error.

### String catalogs (xcstrings)

An original compiler writes `<lang>.lproj/<Table>.strings` and `.stringsdict`:
string units, plural variations, device variations, and `%#@name@`
substitutions with their format specifiers; keys without a source-language
value use the key. `.strings` and `.stringsdict` files are copied.

Not supported: width variations, `STRING_CATALOG_GENERATE_SYMBOLS` (generated
Swift symbols for catalog keys) and extracting new keys from source
(`SWIFT_EMIT_LOC_STRINGS` has no effect).

### Core Data models (momc)

An original compiler (`coredata.rs`) writes `<Model>.momd/<Version>.mom`, an
NSKeyedArchiver of NSManagedObjectModel, NSEntityDescription,
NSAttributeDescription and NSRelationshipDescription with the keys momc writes
(read from Xcode 27.2's output; a binary plist writer with keyed-archiver UIDs
does the encoding), plus `VersionInfo.plist` naming the current version
(`.xccurrentversion`). Entity classes are generated as Xcode generates them
for "Class Definition" (`<Entity>+CoreDataClass.swift` and
`+CoreDataProperties.swift`, with to-many accessors and `Identifiable`) and
"Category/Extension" codegen. Checked by loading both momc's and sable's
model for a corpus app in a probe on the Simulator: the same entities,
classes, attribute types, optionality, defaults, relationships and inverses,
and the same validation behaviour in a store.

Supported: entities (abstract, parent entities), attributes of every type
(scalar or object, defaults, optional, transient, external binary storage,
transformable with value transformer and custom class), relationships (to-one,
to-many, ordered, delete rules, min/max counts, inverses), several model
versions. Not supported: fetched properties and fetch request templates
(error), configurations, user info dictionaries, indexes and uniqueness
constraints, version hash modifiers, and the entity version hashes in
`VersionInfo.plist` (Core Data computes them at run time; lightweight
migration between versions is untested). Objective-C class generation is not
done (Swift only).

### Code signing

An original ad-hoc signer (`sign.rs`) writes what `codesign --force --sign -`
writes for a simulator build: a CodeDirectory (v0x20400, SHA-256, 16 KiB
pages, special slots for Info.plist, requirements and CodeResources),
an empty requirements set and an empty CMS wrapper, and
`_CodeSignature/CodeResources` with Xcode's rules, sealing every file with
SHA-256 (`files2`), nested code (frameworks, extensions) signed first and
then sealed file by file, as codesign does for iOS bundles. There is no SHA-1
anywhere: codesign's version 1 seal (`files`, SHA-1, for systems before OS X
10.9) is written empty, because Security's format check needs the `rules`
and `files` dictionaries to be present while it verifies against `files2`.
`codesign --verify --deep --strict` (Xcode 27.2) accepts the result, also for
an app with extensions (SimpleLogin), and the Simulator installs and launches
it. As Xcode does for the simulator, entitlements
(`CODE_SIGN_ENTITLEMENTS` plus `application-identifier`) go into the
`__TEXT,__entitlements` and `__ents_der` sections, not into the signature:
the simulator refuses ad-hoc signatures that claim entitlements.

### Not available on Linux

- **Metal shaders** (`.metal`): no open compiler produces a `.metallib`
  Apple's Metal accepts. The build warns and `default.metallib` is missing.
  (xtool runs Apple's Windows Metal tools under Wine; not adopted here.)
- **Core ML models**, **Intent definitions** (and the Swift classes Xcode
  generates from them), **Reality Composer** projects, **App Intents
  metadata** (`appintentsmetadataprocessor`): skipped with a warning.
- **App extensions that fail to build** (typically because they use classes
  generated from an Intent definition) are left out of the app with a
  warning naming the extension and its first error; the app is still built
  and runs. A failure in the app target itself fails the build.
- **Test targets** are skipped; **watchOS apps** and other non-iOS products
  are skipped with a warning.
- **Run-script phases** run with the target's build settings in the
  environment; when one fails (usually a macOS-only tool such as SwiftLint or
  Crashlytics) the build warns and continues. `--skip-scripts` skips them.
- **Build tool plugins** of Swift packages (e.g. SwiftLint's) are not run.
- **CocoaPods** is not run: run `pod install` first; the `Pods` project then
  builds like any other project (not part of the corpus yet).
- Xcode's JSON project format (`project.xcproj`) is not read yet.

## Corpus

`scripts/build-corpus.py` builds each project twice, with Xcode on a Mac and
with `sable build` in linux/arm64 Docker (or `--platform linux/amd64`),
installs both on the same iPhone 17 Pro simulator (iOS 27.2, status bar
pinned), screenshots each screen and diffs them (a pixel differs when a
channel differs by more than 8). Third-party sources are cloned at pinned
commits into a scratch directory and never committed.

Results (linux/arm64; full table, amd64 rows, times and screenshots in
[evidence/build/RESULTS.md](../evidence/build/RESULTS.md)):

| Project | What it exercises | Pixels differing vs Xcode | sable clean / incremental | Xcode clean / incremental |
|---|---|---|---|---|
| UIKitTemplate | Xcode UIKit template (storyboards) | 0.000% | 2.5s / 1.0s | 14.0s / 5.7s |
| SwiftUITemplate | Xcode SwiftUI template | 0.000% | 10.4s / 1.1s | 35.6s / 30.4s |
| SwiftDataTemplate | Xcode SwiftUI + SwiftData template (`@Model`, `@Query`) | 0.000% | first build 51.1s (SwiftData interfaces) | 17.6s |
| SymbolShowcase | custom SF Symbols at several sizes and weights, SwiftUI and UIKit | 0.004% | - | - |
| StoryboardShowcase | tab bar, navigation, prototype and static cells, storyboard references, segues, xib, controls, constraints, colour and data assets | 0.000-0.048% (6 screens) | 1.2s / 0.5s | 5.8s / 2.0s |
| SandboxDemo | iphone-sandbox demo-app, plain Swift sources | 0.000% | 12.9s / 1.8s | 4.2s (swiftc script) |
| PackageShowcase | SwiftPM app: executable target, Bundle.module, package asset catalog, remote package | no Xcode reference; launches | 65.8s / 7.7s | - |
| Hackers (MIT) | SwiftUI, 6 local packages, iOS 26 | 0.204% (= Xcode vs Xcode) | 34.3s / 1.5s | 62.3s / 6.2s |
| SimpleLogin (MIT) | SwiftUI, 9 remote packages, Core Data, extensions | 0.480% (PDF logo edges) | 66.1s / 4.0s | 72.0s / 11.7s |
| Zeitgeist (Apache-2.0) | SwiftUI, 4 packages, widgets; animated | 7.163% (Xcode vs Xcode 8.067%) | 30.2s / 15.6s | 91.5s / 25.4s |
| iOSSampleApp (MIT) | UIKit, FeedKit | crashes at launch on iOS 27 in both builds (no scene lifecycle) | 8.2s / 1.9s | 39.9s / 10.1s |

Clean builds on both sides start from resolved packages and a warm SDK module
cache (the local sable numbers for package projects predate `--clean`
rebuilding packages as Xcode's clean does; see the lab numbers below); the very first build after `sable sdk import` also compiles the SDK's
Swift interfaces (about a minute for SwiftUI on this Mac).

## Rebuilding and watching

- No change, no work: after each successful build `sable build` records a
  fingerprint of everything the build depends on (every file under the
  repository's top or the project's folder by path, size and modification
  time, leaving out build output, VCS data and per-user Xcode state; the SDK,
  compiler, sable and the request). A build whose fingerprint matches, and
  whose app is still there, returns the last product at once: 50-60 ms on a
  Graviton (95-105 ms with `docker exec`) for the corpus projects, against
  Xcode's 1.0-2.4 s no-op build. `--clean` always builds; a project of more
  than 50,000 files skips the check.
- `sable build PATH --watch [-d PHONE]` builds and runs the app through
  sabled's build jobs, follows the app's own log, and on every saved change
  (files settled, polled every 250 ms) builds and relaunches it on the same
  phone. Measured on a Graviton with the SwiftUI template: save to relaunched
  app in 1.5 s (0.54 s of it the build). Each build appears in the viewer,
  which follows builds started anywhere (`--watch`, MCP, other clients) and
  then streams the running app's log.

## Popular open-source apps

Six widely used apps (IceCubesApp, NetNewsWire, mastodon-ios, wikipedia-ios, Pocket Casts,
DuckDuckGo) are the next build corpus: IceCubesApp builds, NetNewsWire compiles and links, and the
rest stop at the gaps listed with each in
[evidence/build/COMPAT.md](../evidence/build/COMPAT.md), most often packages that rely on Xcode's
implicit resource rules.

## Running what you built

- `sable build --run [-d PHONE] [--type T] [--ios V] [--engine E]` builds,
  then does what `sable run APP` does (start the daemon if needed, create or
  boot a phone, install, launch) and prints the same output.
- MCP: `build` returns the build result; `build_and_run` builds, installs and
  launches on a phone and returns a screenshot like every action
  (`screenshot`, `format`). Both take `path`, `scheme`, `target`,
  `configuration`, `sdk` and `clean`; `build_and_run` also takes `phone`, or
  `device` and `ios` as `start_phone` does. A build error comes back as the
  tool error with the compiler's diagnostics.
- Which phone: without `phone`, a phone on the imported iOS runtime of the
  SDK's version (else the newest imported iOS runtime) is reused or made. The
  built-in sable-profile runtime runs only apps written against Sable's UIKit
  subset, never an app built from an Xcode project or package.
- Checked on a clean Graviton (c8g.4xlarge, Ubuntu 24.04, the sable-build
  image built there, the SDK imported from a partial Xcode.app holding only
  the SDK and the toolchain's iOS-simulator libraries, the iOS 27.2 runtime by
  reference): one MCP `build_and_run {path}` call each built, installed,
  launched and returned a screenshot of the UIKit template, the SwiftUI
  template, SimpleLogin and Hackers.

## Platforms and timing

On the lab (a dedicated Graviton c8g.4xlarge against Xcode 27.2 on an M4 EC2
Mac; [evidence/build/LAB.md](../evidence/build/LAB.md)):

| Project | first build after import (sable / Xcode cold) | clean | incremental |
|---|---|---|---|
| UIKitTemplate | 4.5 s / 26.0 s | 0.55 s / 1.6 s | 0.45 s / 1.0 s |
| SwiftUITemplate | 4.6 s / 4.1 s | 0.50 s / 1.6 s | 0.42 s / 1.0 s |
| Hackers | 28.7 s / 23.7 s | 13.6 s / 10.5 s | 1.2 s / 2.4 s |
| SimpleLogin | 32.4 s / 27.1 s | 14.4 s / 11.8 s | 2.2 s / 2.3 s |

What made the difference, measured on SimpleLogin's clean build (31.9 s to
14.4 s) and first builds (65-186 s to 4.5-32 s):

- prebuilt SDK modules (above);
- Swift packages: mostly-remote package graphs compile whole-module with
  `-num-threads` (one frontend per module instead of one per batch of files,
  each of which loaded the SDK's modules again: 128 CPU-seconds down to 29,
  9.8 s to 4.5 s). Graphs of mostly local packages (part of the app, and often
  a chain of modules) still compile file by file, where whole-module type
  checking would lengthen the critical path (Hackers: 11.3 s against 22.9 s);
- asset catalogs: renditions (PNG decoding, SVG rasterising, LZFSE) are
  produced on every core (a patch to AssetKit: 5.3 s to 1.6 s), and targets
  with identical catalogs in one build (an app and its extensions) compile
  them once.

The remaining gap on package-heavy clean builds is the package graph itself:
Hackers' local modules form a chain that compiles one module after another,
and a Graviton4 core is slower than an M4 core on that single-threaded path.

The sable-build image builds for linux/arm64 and linux/amd64 from the same
Dockerfile. Both are checked on the corpus; amd64 ran under emulation on an
Apple-silicon Mac, so its times are not meaningful, and with 8 GB of Docker
memory emulated builds need `-j 3` (`scripts/build-corpus.py --platform
linux/amd64 --jobs 3`). Build times in the corpus table are from linux/arm64
Docker on the same Mac that runs Xcode (shared with other work). Clean builds
keep resolved Swift packages on both sides; incremental builds touch one
Swift source and rebuild. Unchanged Swift package graphs, asset catalogs,
storyboards and xibs are reused between builds, and the SDK module cache
(SwiftUI's interfaces) is shared across projects, so the first build after an
SDK import is slower than later ones.
