#!/usr/bin/env bash
# Rebuild FirstFrame's unmodified main.m with open-source LLVM and no Apple SDK:
# clang compiles against scripts/fleet/sdkfree/include (original declarations),
# rust-lld links it against Sable's original providers at their real install
# names. Run scripts/build-firstframe.sh first for the providers (on Linux it
# builds only the providers). Output: artifacts/firstframe/FirstFrame-{O0,Os}-llvm
set -euo pipefail
cd "$(dirname "$0")/../.."
src=modules/sable/fixtures/apps/FirstFrame
out=artifacts/firstframe
cc="${SABLE_CC:-clang}"
host="$(rustc -vV | sed -n 's/^host: //p')"
linker="${SABLE_LD:-$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld}"
empty="$(mktemp -d)"
for opt in O0 Os; do
  # -nostdinc / empty sysroot: nothing outside the repo's own declarations is visible.
  "$cc" -target arm64-apple-ios17.0-simulator -isysroot "$empty" -nostdinc -Wno-incompatible-sysroot \
    -I scripts/fleet/sdkfree/include -fobjc-arc "-$opt" -c "$src/main.m" -o "$out/main-$opt-llvm.o"
  "$linker" -flavor darwin -arch arm64 -platform_version ios-simulator 17.0 17.0 -fixup_chains -e _main \
    "$out/main-$opt-llvm.o" "$out/UIKit.dylib" "$out/Foundation.dylib" "$out/libobjc.dylib" "$out/libSystem.dylib" \
    -o "$out/FirstFrame-$opt-llvm"
done
rmdir "$empty"
# The lifecycle tests drive this SDK-free build on every host.
cp "$out/FirstFrame-Os-llvm" modules/sable/fixtures/bin/firstframe/
"$cc" --version | head -1
