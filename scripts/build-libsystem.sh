#!/bin/sh
# Build Sable's own libsystem_kernel, libsystem_platform and libsystem_pthread
# (modules/sable/libsystem, original MIT code) for arm64 iOS-simulator
# processes, with open-source clang and lld. They replace the three macOS
# host libraries a simulator process loads from /usr/lib/system.
#
#   scripts/build-libsystem.sh [OUT_DIR]     (default: modules/sable/libsystem/bin)
#
# Needs clang (any recent LLVM; the dev image's Debian clang 14 works) and
# rust-lld (from the Rust toolchain) or SABLE_LD pointing at an ld64.lld.
set -eu
cd "$(dirname "$0")/.."
SRC=modules/sable/libsystem
OUT=${1:-$SRC/bin}
mkdir -p "$OUT"
OBJ=$(mktemp -d "${TMPDIR:-/tmp}/sable-libsystem.XXXXXX")
trap 'rm -rf "$OBJ"' EXIT
CC=${CC:-clang}
if [ -z "${SABLE_LD:-}" ]; then
  host=$(rustc -vV | sed -n 's/^host: //p')
  SABLE_LD="$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld -flavor darwin"
fi
CFLAGS="-target arm64-apple-ios17.0-simulator -march=armv8.1-a -O2 -ffreestanding -nostdinc -fno-builtin -fno-stack-protector
  -fno-common -fvisibility=hidden -fno-omit-frame-pointer -funwind-tables -Wall -Wextra -Werror
  -Wno-unused-parameter -Wno-incompatible-library-redeclaration -Wno-builtin-requires-header
  -Wno-dollar-in-identifier-extension -I$SRC/include"
LDFLAGS="-arch arm64 -platform_version ios-simulator 17.0 17.0 -dylib -current_version 1.0
  -compatibility_version 1.0 -fixup_chains"

# Syscall and trap stubs from the table
TRACE=${SABLE_LIBSYSTEM_TRACE:-0}
awk -v trace="$TRACE" '
  /^#/ || NF < 3 { next }
  {
    sym = $1; kind = $2; n = $3
    printf "\t.globl \"%s\"\n\t.p2align 2\n\"%s\":\n", sym, sym
    if (trace == 1) {
      printf "\tstp\tx29, x30, [sp, #-80]!\n\tmov\tx29, sp\n\tstp\tx0, x1, [sp, #16]\n\tstp\tx2, x3, [sp, #32]\n"
      printf "\tstp\tx4, x5, [sp, #48]\n\tstp\tx6, x7, [sp, #64]\n\tadr\tx0, \"%s\"\n\tbl\t___sable_trace\n", sym
      printf "\tldp\tx0, x1, [sp, #16]\n\tldp\tx2, x3, [sp, #32]\n\tldp\tx4, x5, [sp, #48]\n\tldp\tx6, x7, [sp, #64]\n\tldp\tx29, x30, [sp], #80\n"
    }
    if (kind == "bsd") {
      ce = (sym ~ /NOCANCEL|nocancel/) ? "___sable_cerror_nocancel" : "___sable_cerror"
      printf "\tmov\tx16, #%d\n\tsvc\t#0x80\n\tb.cs\t1f\n\tret\n1:\tb\t%s\n", n, ce
    } else {
      printf "\tmov\tx16, #-%d\n\tsvc\t#0x80\n\tret\n", n
    }
  }
  BEGIN { print "// generated from syscalls.tab by scripts/build-libsystem.sh\n\t.text" }
' "$SRC/kernel/syscalls.tab" > "$OBJ/syscalls.s"

build() { # name sources... -- ld args
  name=$1; shift
  objs=""
  extra=""
  if [ "$TRACE" = 1 ]; then
    extra="-finstrument-functions -DSABLE_LIB=\"${name#libsystem_}\""
    o="$OBJ/$name-trace.o"
    # shellcheck disable=SC2086
    $CC $CFLAGS "-DSABLE_LIB=\"${name#libsystem_}\"" -c $SRC/include/sable_trace.c -o "$o"
    objs="$o"
  fi
  while [ $# -gt 0 ] && [ "$1" != "--" ]; do
    o="$OBJ/$name-$(basename "$1").o"
    # shellcheck disable=SC2086
    $CC $CFLAGS $extra -c "$1" -o "$o"
    objs="$objs $o"
    shift
  done
  [ $# -gt 0 ] && shift
  # shellcheck disable=SC2086
  $SABLE_LD $LDFLAGS -install_name "/usr/lib/system/$name.dylib" $objs "$@" -o "$OUT/$name.dylib"
}

build libsystem_kernel "$OBJ/syscalls.s" $SRC/kernel/entry.s $SRC/kernel/*.c
build libsystem_platform $SRC/platform/*.s $SRC/platform/*.c -- "$OUT/libsystem_kernel.dylib"
build libsystem_pthread $SRC/pthread/*.s $SRC/pthread/*.c -- "$OUT/libsystem_kernel.dylib" "$OUT/libsystem_platform.dylib"
ls -l "$OUT"/*.dylib
