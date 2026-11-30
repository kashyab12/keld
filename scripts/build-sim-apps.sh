#!/bin/sh
# Build the milestone-2 apps for the iOS Simulator (arm64) into $1 (default:
# a temp dir): InputLab (an original single-screen input test app),
# FlowLab (an original app with one screen per common UIKit flow),
# Forecast (an original SwiftUI app that is broken on purpose: its Info.plist
# lacks the ForecastServer key it needs, for diagnosis tests),
# UIKitTemplate (Xcode's iOS App template, UIKit + storyboards,
# from modules/sable/fixtures/sim/apps/UIKitTemplate) and SandboxDemo (the
# SwiftUI demo from Verbiflow/iphone-sandbox, fetched with gh, not vendored).
# The built apps stay on this Mac.
set -eu
cd "$(dirname "$0")/.."
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
OUT=${1:-$(mktemp -d "${TMPDIR:-/tmp}/sable-apps.XXXXXX")}
SDK=$(xcrun --sdk iphonesimulator --show-sdk-path)
T=arm64-apple-ios17.0-simulator

A=$OUT/UIKitTemplate.app
rm -rf "$A"; mkdir -p "$A"
S=modules/sable/fixtures/sim/apps/UIKitTemplate
xcrun --sdk iphonesimulator swiftc -target $T -sdk "$SDK" -O -module-name UIKitTemplate \
  "$S/AppDelegate.swift" "$S/SceneDelegate.swift" "$S/ViewController.swift" -o "$A/UIKitTemplate"
for sb in Main LaunchScreen; do
  xcrun ibtool --compile "$A/$sb.storyboardc" --target-device iphone --minimum-deployment-target 17.0 "$S/$sb.storyboard"
done
cp "$S/Info.plist" "$A/Info.plist"
codesign -s - -f "$A" >/dev/null

L=$OUT/InputLab.app
rm -rf "$L"; mkdir -p "$L"
xcrun --sdk iphonesimulator swiftc -target $T -sdk "$SDK" -O -parse-as-library -module-name InputLab \
  modules/sable/fixtures/sim/apps/InputLab/InputLab.swift -o "$L/InputLab"
cp modules/sable/fixtures/sim/apps/InputLab/Info.plist "$L/Info.plist"
codesign -s - -f "$L" >/dev/null

W=$OUT/FlowLab.app
rm -rf "$W"; mkdir -p "$W"
xcrun --sdk iphonesimulator swiftc -target $T -sdk "$SDK" -O -parse-as-library -module-name FlowLab \
  modules/sable/fixtures/sim/apps/FlowLab/FlowLab.swift -o "$W/FlowLab"
cp modules/sable/fixtures/sim/apps/FlowLab/Info.plist "$W/Info.plist"
codesign -s - -f "$W" >/dev/null

F=$OUT/Forecast.app
rm -rf "$F"; mkdir -p "$F"
xcrun --sdk iphonesimulator swiftc -target $T -sdk "$SDK" -O -parse-as-library -module-name Forecast \
  modules/sable/fixtures/sim/apps/Forecast/Forecast.swift -o "$F/Forecast"
cp modules/sable/fixtures/sim/apps/Forecast/Info.plist "$F/Info.plist"
codesign -s - -f "$F" >/dev/null

D=$OUT/SandboxDemo.app
rm -rf "$D"; mkdir -p "$D"
GH=${GH:-gh}
"$GH" api repos/Verbiflow/iphone-sandbox/contents/demo-app/App.swift --jq .content | base64 -d > "$OUT/SandboxDemo.swift"
"$GH" api repos/Verbiflow/iphone-sandbox/contents/demo-app/build.sh --jq .content | base64 -d \
  | sed -n "/<?xml/,/<\/plist>/p" > "$D/Info.plist"
xcrun --sdk iphonesimulator swiftc -parse-as-library -target $T -sdk "$SDK" -O "$OUT/SandboxDemo.swift" -o "$D/SandboxDemo"
codesign -s - -f "$D" >/dev/null
echo "$OUT"
