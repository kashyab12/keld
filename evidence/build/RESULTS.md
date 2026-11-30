# sable build corpus

Each project is built twice: by Xcode on this Mac (reference) and by `sable build` on Linux in Docker.
Both apps are launched on the same iPhone 17 Pro simulator (iOS 27.2, status bar pinned) and screenshotted.
A pixel differs when any channel differs by more than 8. A screen passes when the Linux build differs from the Xcode build by at most 1% more than two launches of the Xcode build differ from each other (animations, transient system UI). Regenerate with `scripts/build-corpus.py`.
Clean builds keep resolved Swift packages (Xcode `clean build`; `sable build --clean`). Incremental builds rebuild after touching one Swift source (`touched` in RESULTS.json).
Linux timings come from linux/arm64 Docker on this Mac (Apple silicon, 14 cores, shared with other work); amd64 rows check correctness only.

| Project | Kind | Linux platform | Xcode clean | sable clean | Xcode incremental | sable incremental | Launches | Screens | Pixels differing (Xcode vs sable) | Xcode vs Xcode (noise) | Result |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Hackers | SwiftUI, 6 local SPM packages, iOS 26 | linux/arm64 | 62.3s | 34.3s | 6.2s | 1.5s | yes | launch | 0.204% | 0.204% | PASS |
| PackageShowcase | SwiftPM app package: executable target, Bundle.module resources, asset catalog, remote dependency (original) | linux/arm64 | n/a | 65.8s | - | 7.7s | yes | launch | no reference | - | PASS |
| SandboxDemo | Plain Swift sources (iphone-sandbox demo-app), SwiftUI | linux/arm64 | 4.2s | 12.9s | - | 1.8s | yes | launch | 0.000% | 0.000% | PASS |
| SimpleLogin | SwiftUI, 9 SPM packages, extensions, iOS 15 | linux/amd64 | 159.0s | 953.1s | 19.3s | 28.9s | yes | launch | 0.480% | 10.654% | PASS |
| SimpleLogin | SwiftUI, 9 SPM packages, extensions, iOS 15 | linux/arm64 | 72.0s | 66.1s | 11.7s | 4.0s | yes | launch | 0.480% | 0.000% | PASS |
| StoryboardShowcase | UIKit storyboards, xib, asset catalog (original) | linux/amd64 | 41.3s | 95.1s | 5.5s | 15.8s | yes | controls, detail, list | 1.249% | 1.249% | PASS |
| StoryboardShowcase | UIKit storyboards, static table cells, storyboard references, xib, asset catalog (original) | linux/arm64 | 5.8s | 1.2s | 2.0s | 0.5s | yes | about, controls, detail, list, more, settings | 0.048% | 0.000% | PASS |
| SwiftDataTemplate | Xcode SwiftUI template with SwiftData storage (@Model, @Query) | linux/arm64 | 17.6s | 51.1s | 6.0s | 2.8s | yes | launch | 0.000% | 0.000% | PASS |
| SwiftUITemplate | Xcode SwiftUI template | linux/amd64 | 53.0s | 75.8s | 4.7s | 12.6s | yes | launch | 0.000% | 0.000% | PASS |
| SwiftUITemplate | Xcode SwiftUI template | linux/arm64 | 35.6s | 10.4s | 30.4s | 1.1s | yes | launch | 0.000% | 0.000% | PASS |
| UIKitTemplate | Xcode UIKit storyboard template | linux/amd64 | 23.3s | 15.2s | 6.9s | 8.2s | yes | launch | 0.000% | 0.000% | PASS |
| UIKitTemplate | Xcode UIKit storyboard template | linux/arm64 | 14.0s | 2.5s | 5.7s | 1.0s | yes | launch | 0.000% | 0.000% | PASS |
| Zeitgeist | SwiftUI, 4 SPM packages, widgets | linux/arm64 | 91.5s | 30.2s | 25.4s | 15.6s | yes | launch | 7.163% | 8.067% | PASS |
| iOSSampleApp | UIKit, SPM (FeedKit), launch storyboard, asset catalog | linux/arm64 | 39.9s | 8.2s | 10.1s | 1.9s | no | launch | 0.195% | 0.000% | SAME (both crash) |

Screenshots (Xcode, sable build, diff with differing pixels in red) are in `shots/`.

## Projects

| Project | Source | Revision | Licence | Notes |
|---|---|---|---|---|
| Hackers | https://github.com/weiran/Hackers | bac24ea7bd86 | MIT | Remaining difference is the same between two Xcode launches (an animated element). |
| PackageShowcase | corpus/PackageShowcase |  | MIT (this repository) | no Xcode reference (Xcode cannot build a bare SwiftPM package as an iOS app); launch-only check |
| SandboxDemo | Verbiflow/iphone-sandbox |  | Verbiflow/iphone-sandbox (private; fetched at test time, not vendored) | Reference built by the project's own build.sh (swiftc on the Mac); sable builds the folder of sources. |
| SimpleLogin | https://github.com/simple-login/Simple-Login-iOS | 0066577eb47f | MIT | Differences are along the edges of the PDF logo, which sable rasterises at build time (actool keeps the vector). Core Data model and generated entity classes come from sable. |
| StoryboardShowcase | corpus/StoryboardShowcase |  | MIT (this repository) |  |
| SwiftDataTemplate | corpus/SwiftDataTemplate |  | Xcode template output |  |
| SwiftUITemplate | corpus/SwiftUITemplate |  | Xcode template output |  |
| UIKitTemplate | corpus/UIKitTemplate |  | Xcode template output |  |
| Zeitgeist | https://github.com/daneden/Zeitgeist | 89011a960825 | Apache-2.0 | Animated background and icon: two launches of the Xcode build differ as much. Its two extensions need classes generated from an Intent definition (intentbuilderc), so sable leaves them out with a warning; the app itself matches. app extension SelectWidgetAccountIntent was NOT built and is not embedded. app extension ZeitgeistWidgetsExtension was NOT built and is not embedded. |
| iOSSampleApp | https://github.com/igorkulman/iOSSampleApp | 75e0d38706e5 | MIT | The app has no UIScene lifecycle; iOS 27 UIKit traps at launch for such apps, in the Xcode build and the sable build alike. |
