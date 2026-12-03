#!/bin/sh
# Install Sable: one command, Linux (x86_64, arm64) or macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/kashyab12/keld/main/scripts/install.sh | sh
#
# Builds from source (there are no release binaries yet) and installs
#   $PREFIX/bin/sable, $PREFIX/bin/sabled
#   $PREFIX/share/sable/profile/   Sable's original UIKit-profile providers
#   $PREFIX/share/sable/examples/  FirstFrame.app (`sable demo`)
#   $PREFIX/share/sable/docs/      AGENTS.md, llms.txt, docs/ (`sable docs`)
# with PREFIX=/usr/local for root, else $HOME/.local. No Apple files are downloaded.
#
# Settings (environment):
#   SABLE_PREFIX=DIR     install prefix (default /usr/local as root, else ~/.local)
#   SABLE_REF=REF        branch, tag or commit to build (default main)
#   SABLE_SHA256=HEX     check the downloaded source tarball against this SHA-256
#                        before extracting it; a mismatch stops the install
#   SABLE_SRC=DIR        build this checkout instead of downloading (read-only is fine)
#   CARGO_TARGET_DIR=DIR where to build (default: next to the source, else a temp dir)
#   SABLE_NO_RUSTUP=1    never install Rust; fail if cargo is missing
#
# Verifying the download: Sable has no releases or signatures yet, so the only
# check is a hash you supply. Pin a commit and the hash of its tarball, taken from
# a copy you trust:
#   curl -fsSL https://codeload.github.com/kashyab12/keld/tar.gz/COMMIT | sha256sum
#   SABLE_REF=COMMIT SABLE_SHA256=HASH sh install.sh
# The installer prints the hash of every download. A branch such as main moves,
# so its hash changes with each commit. Without SABLE_SHA256 the source is
# trusted as HTTPS from GitHub delivered it, and so is rustup.
set -eu
case "${1:-}" in
  -h|--help) sed -n '2,/^set -eu/p' "$0" 2>/dev/null | sed '$d; s/^# \{0,1\}//' || echo "see the comments at the top of install.sh"; exit 0;;
  "") ;;
  *) echo "sable-install: unknown argument $1 (settings are environment variables: run with --help)" >&2; exit 2;;
esac

say() { printf 'sable-install: %s\n' "$*" >&2; }
die() { say "error: $*"; exit 1; }
now() { date +%s; }
T0=$(now)

# root installs system-wide (on PATH); everyone else into ~/.local.
if [ -z "${SABLE_PREFIX:-}" ] && [ "$(id -u)" = 0 ]; then SABLE_PREFIX=/usr/local; fi
PREFIX=${SABLE_PREFIX:-$HOME/.local}
REF=${SABLE_REF:-main}
os=$(uname -s); arch=$(uname -m)
case "$os/$arch" in
  Linux/x86_64|Linux/aarch64|Linux/arm64|Darwin/arm64|Darwin/x86_64) ;;
  *) die "unsupported platform $os/$arch (Sable builds on Linux x86_64/arm64 and macOS)";;
esac
say "installing Sable ($REF) for $os/$arch into $PREFIX"

# System tools: a C linker for Rust, curl/tar to fetch, xz for .xip imports.
need=""
command -v cc >/dev/null 2>&1 || need="$need cc"
command -v curl >/dev/null 2>&1 || need="$need curl"
command -v tar >/dev/null 2>&1 || need="$need tar"
command -v xz >/dev/null 2>&1 || need="$need xz"
if [ -n "$need" ]; then
  if [ "$os" = Linux ] && [ "$(id -u)" = 0 ] && command -v apt-get >/dev/null 2>&1; then
    say "installing system packages for:$need"
    DEBIAN_FRONTEND=noninteractive apt-get update -qq >/dev/null
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      ca-certificates curl tar xz-utils gcc libc6-dev >/dev/null
  elif echo "$need" | grep -q -e cc -e curl -e tar; then
    case "$os" in
      Linux) die "missing:$need. Install them first, e.g. sudo apt-get install -y curl gcc libc6-dev xz-utils (Fedora: sudo dnf install curl gcc xz)";;
      Darwin) die "missing:$need. Install the Xcode command line tools: xcode-select --install";;
    esac
  else
    say "note: xz is missing; you need it only to import an Xcode .xip (apt-get install xz-utils / brew install xz)"
  fi
fi

# Source, checked before anything else is installed.
if [ -n "${SABLE_SRC:-}" ]; then
  [ -z "${SABLE_SHA256:-}" ] || die "SABLE_SHA256 checks a download, and SABLE_SRC skips the download: unset one"
  SRC=$SABLE_SRC
else
  WORK=$(mktemp -d "${TMPDIR:-/tmp}/sable-install.XXXXXX")
  trap 'rm -rf "$WORK"' EXIT
  URL="https://codeload.github.com/kashyab12/keld/tar.gz/$REF"
  say "downloading source ($REF)"
  curl -fsSL "$URL" -o "$WORK/source.tar.gz" || die "could not download $URL"
  if command -v sha256sum >/dev/null 2>&1; then sum=$(sha256sum "$WORK/source.tar.gz")
  else sum=$(shasum -a 256 "$WORK/source.tar.gz"); fi
  sum=${sum%% *}
  say "source sha256 $sum"
  if [ -n "${SABLE_SHA256:-}" ]; then
    want=$(printf %s "$SABLE_SHA256" | tr 'A-F' 'a-f')
    [ "$sum" = "$want" ] || die "the download from $URL has SHA-256 $sum, not SABLE_SHA256=$SABLE_SHA256: nothing was extracted or installed"
    say "source matches SABLE_SHA256"
  fi
  mkdir "$WORK/src"
  tar -xzf "$WORK/source.tar.gz" -C "$WORK/src" || die "could not extract $URL"
  rm -f "$WORK/source.tar.gz"
  SRC=$(find "$WORK/src" -mindepth 1 -maxdepth 1 -type d | head -n 1)
fi
[ -f "$SRC/modules/sable/Cargo.toml" ] || die "$SRC is not a Sable checkout"

# Rust 1.93.1 or newer.
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
if ! command -v cargo >/dev/null 2>&1; then
  [ "${SABLE_NO_RUSTUP:-0}" = 1 ] && die "cargo not found and SABLE_NO_RUSTUP=1. Install Rust 1.93.1+ from https://rustup.rs"
  say "Rust not found: installing a minimal toolchain with rustup (into ~/.cargo, ~/.rustup)"
  curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable >/dev/null 2>&1 \
    || die "rustup failed; install Rust from https://rustup.rs and re-run"
  . "$HOME/.cargo/env"
fi
rustv=$(rustc --version | awk '{print $2}')
case "$rustv" in
  1.9[3-9]*|1.[1-9][0-9][0-9]*|[2-9]*) ;;
  *) die "Rust $rustv is too old (need 1.93.1+): run rustup update";;
esac

T1=$(now)
say "building (about a minute on a recent machine)"
# Build next to the source, or in a scratch directory when the source is
# read-only (SABLE_SRC on a shared or mounted tree).
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
  TARGET=$CARGO_TARGET_DIR
elif [ -w "$SRC" ]; then
  TARGET=$SRC/target
else
  [ -n "${WORK:-}" ] || { WORK=$(mktemp -d "${TMPDIR:-/tmp}/sable-install.XXXXXX"); trap 'rm -rf "$WORK"' EXIT; }
  TARGET=$WORK/target
fi
(cd "$SRC" && CARGO_TARGET_DIR="$TARGET" cargo build --release --locked -p sable -q) \
  || die "the build failed (see the output above)"
T2=$(now)

mkdir -p "$PREFIX/bin" "$PREFIX/share/sable/profile" "$PREFIX/share/sable/examples/FirstFrame.app"
install -m 755 "$TARGET/release/sable" "$TARGET/release/sabled" "$PREFIX/bin/"
F="$SRC/modules/sable/fixtures"
for lib in UIKit Foundation libobjc libSystem; do
  install -m 644 "$F/bin/firstframe/$lib.dylib" "$PREFIX/share/sable/profile/"
done
install -m 644 "$F/apps/FirstFrame/Info.bplist" "$PREFIX/share/sable/examples/FirstFrame.app/Info.plist"
install -m 755 "$F/bin/firstframe/FirstFrame-Os-llvm" "$PREFIX/share/sable/examples/FirstFrame.app/FirstFrame"
# The agent's source: on a Mac, `sable runtime import` builds it with Xcode.
mkdir -p "$PREFIX/share/sable/agent"
install -m 644 "$SRC/modules/sable/agent/SableAgent.m" "$PREFIX/share/sable/agent/"
mkdir -p "$PREFIX/share/sable/docs/docs"
install -m 644 "$SRC/AGENTS.md" "$SRC/llms.txt" "$PREFIX/share/sable/docs/"
install -m 644 "$SRC"/docs/*.md "$PREFIX/share/sable/docs/docs/"

say "installed in $(( $(now) - T0 ))s (build $(( T2 - T1 ))s): $PREFIX/bin/sable"
case ":$PATH:" in
  *":$PREFIX/bin:"*) ;;
  *) if [ "$PREFIX" = "$HOME/.local" ] && grep -qs '\.local/bin' "$HOME/.profile" "$HOME/.bash_profile" "$HOME/.zprofile" 2>/dev/null; then
       say "new login shells will find sable (your profile adds ~/.local/bin); in this shell run:"
       say "  export PATH=\"$PREFIX/bin:\$PATH\""
     else
       say "$PREFIX/bin is not on your PATH yet. Run this, and add the same line to your shell profile:"
       say "  export PATH=\"$PREFIX/bin:\$PATH\""
     fi;;
esac
say "next: sable demo   (Sable's own example app)"
say "real iOS apps (Linux arm64): import your Xcode's iOS runtime, see \`sable docs real-apps\`"
