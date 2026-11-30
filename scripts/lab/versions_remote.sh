#!/bin/sh
# On a Linux lab box: every iOS runtime under /lab/apple, end to end through
# sabled. Imports each runtime (by reference, with the agent and, for runtimes
# that ship none, the Mac-built dyld cache), then for each case `sable run`s
# SandboxDemo with --runtime and --type, takes a screenshot, taps "+", and
# checks that the tap changed the screen and that the version chosen is the
# one asked for. Results: OUT/summary.txt, OUT/CASE/{before,after}.png.
#
#   versions_remote.sh [OUT]       (default /lab/out/versions)
#
# Its own SABLE_HOME and daemon port, so it never touches another daemon.
set -u
OUT=${1:-/lab/out/versions}
SABLE=${SABLE:-/lab/target/release/sable}
# the agent and apps of the commit under test, when shipped next to the lab's own
AGENT=/lab/apple/versions/ship/agent/libSableAgent.dylib
[ -f "$AGENT" ] || AGENT=/lab/apple/agent/libSableAgent.dylib
APPS=/lab/apple/versions/apps
[ -d "$APPS/SandboxDemo.app" ] || APPS=/lab/apple/apps
export SABLE_HOME=$OUT/home SABLE_ADDR=127.0.0.1:7499
rm -rf "$OUT"; mkdir -p "$OUT"
S=$OUT/summary.txt
: > "$S"
say() { echo "$*" | tee -a "$S"; }
"$SABLE" daemon stop >/dev/null 2>&1
say "sable $(cat /lab/src/.lab-sha 2>/dev/null) on $(uname -m), $(nproc) CPUs; agent $AGENT; apps $APPS"
"$SABLE" devicetype import /lab/apple/devicetypes >/dev/null 2>&1 || say "devicetype import failed"

for root in /lab/apple/runtime/RuntimeRoot /lab/apple/rt-*/Resources/RuntimeRoot; do
  [ -f "$root/usr/lib/dyld_sim" ] || continue
  build=$(sed -n '/ProductBuildVersion/{n;s/.*<string>\(.*\)<\/string>.*/\1/p}' "$root/System/Library/CoreServices/SystemVersion.plist")
  set -- --reference --agent "$AGENT" --accept-apple-license --json
  cache=$(ls -d /lab/apple/dyld-"$build"/* 2>/dev/null | head -1)
  [ -n "$cache" ] && set -- "$@" --dyld-cache "$cache"
  if "$SABLE" runtime import "$root" "$@" > "$OUT/import-$build.json" 2> "$OUT/import-$build.err"; then
    say "import $build: $(python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); print(r["id"], "ready" if r.get("ready", True) else "NOT READY: " + r.get("problem", ""), "restricted to", r.get("restricted_to_device_types") or "nothing")' "$OUT/import-$build.json")"
  else
    say "import $build: FAILED $(tail -2 "$OUT/import-$build.err" | tr '\n' ' ')"
  fi
done
"$SABLE" runtime ls --json > "$OUT/runtimes.json"

# runtime selector | device type | expected build
run_case() {
  sel=$1; type=$2; want=$3
  name=$(echo "$sel-$type" | tr ' .' '__')
  d=$OUT/$name; mkdir -p "$d"
  if ! "$SABLE" run "$APPS/SandboxDemo.app" --runtime "$sel" --type "$type" --json > "$d/run.json" 2> "$d/run.err"; then
    say "$sel / $type: run FAILED: $(tail -3 "$d/run.err" | tr '\n' ' ')"
    return
  fi
  dev=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["device"]["id"])' "$d/run.json")
  got=$(python3 -c '
import json, sys
d = json.load(open(sys.argv[1]))["device"]
print(d.get("runtime"), "|", d.get("device_type"), "|", json.dumps(d.get("screen")))' "$d/run.json")
  sleep 3
  "$SABLE" -d "$dev" screenshot "$d/before.png" > /dev/null 2>&1
  w=$(python3 -c 'import struct,sys; b=open(sys.argv[1],"rb").read(24); print(struct.unpack(">II", b[16:24])[0])' "$d/before.png" 2>/dev/null || echo 0)
  h=$(python3 -c 'import struct,sys; b=open(sys.argv[1],"rb").read(24); print(struct.unpack(">II", b[16:24])[1])' "$d/before.png" 2>/dev/null || echo 0)
  # SandboxDemo's "+": 50 pt right of the middle, 449/874 of the way down
  x=$((w / 2 + 50)); y=$((h * 449 / 874))
  "$SABLE" -d "$dev" tap "$x" "$y" --output "$d/after.png" > "$d/tap.out" 2>&1
  sleep 2
  "$SABLE" -d "$dev" screenshot "$d/after.png" > /dev/null 2>&1
  changed=$(cmp -s "$d/before.png" "$d/after.png" && echo no || echo yes)
  build_ok=$(echo "$got" | grep -qi "$want" && echo yes || echo "NO (wanted $want)")
  say "$sel / $type: device $dev on $got; screenshot ${w}x${h}; tap ($x, $y) changed the screen: $changed; runtime is $want: $build_ok"
  "$SABLE" logs --tail 40 -d "$dev" > "$d/logs.txt" 2>&1
  "$SABLE" device rm "$dev" > /dev/null 2>&1
}
# one case per imported runtime: a general runtime on iPhone 15 Pro, a
# device-specific one on the device type it is limited to (matched as sabled
# matches it: identifier, model identifier or product class)
python3 - "$OUT/runtimes.json" /lab/apple/devicetypes <<'PY' > "$OUT/cases.txt"
import json, os, plistlib, sys
types = {}
for d in os.listdir(sys.argv[2]):
    p = os.path.join(sys.argv[2], d, "Contents/Resources/profile.plist")
    try:
        pr = plistlib.load(open(p, "rb"))
    except Exception:
        continue
    name = d[:-len(".simdevicetype")]
    ids = {name, "com.apple.CoreSimulator.SimDeviceType." + name.replace(" ", "-"), pr.get("modelIdentifier"),
           pr.get("productClass"), "com.apple.CoreSimulator.SimDeviceType." + str(pr.get("productClass"))}
    ids |= set(pr.get("representedModelIdentifiers", []))
    types[name] = ids
rts = [r for r in json.load(open(sys.argv[1])) if r.get("kind") == "ios-simulator"]
# a general runtime per version: the one `--runtime 'iOS V'` picks (newest build)
general = {}
for r in rts:
    if not r.get("restricted_to_device_types"):
        if r["version"] not in general or r["build"] > general[r["version"]]["build"]:
            general[r["version"]] = r
for r in rts:
    if not r.get("restricted_to_device_types") and general[r["version"]] is not r:
        continue
    restricted = r.get("restricted_to_device_types") or []
    t = "iPhone 15 Pro"
    if restricted:
        t = next((n for n, ids in types.items() if ids & set(restricted)), None)
        if not t:
            continue
    print(f"iOS {r['version']}|{t}|{r['build']}")
PY
while IFS='|' read -r sel type want; do run_case "$sel" "$type" "$want" < /dev/null; done < "$OUT/cases.txt"
"$SABLE" daemon stop > /dev/null 2>&1
echo "done: $S"
