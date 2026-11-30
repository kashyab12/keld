#!/bin/sh
# Dynamic instruction-class sampling of real simulator code under Sable.
#
# On an Apple-silicon Mac with Docker (linux/arm64, e.g. OrbStack):
#  1. builds the fixture tools and the milestone-2 apps with the iphonesimulator
#     SDK (as scripts/real-runtime.sh and scripts/build-sim-apps.sh do);
#  2. builds Sable and a local image with Debian's linux-perf on top of
#     sable-arm-dev:latest;
#  3. in a --privileged container, records user-mode PC samples
#     (perf record -e cpu-clock -F 20000 --all-user) of foundation_tool and
#     runloop_tool (5 runs each) and of UIKitTemplate and SandboxDemo for 25 s;
#  4. maps the samples to instruction words on the Mac and classifies them
#     (scripts/xjit-coverage-dynamic.py -> evidence/xjit/coverage-dynamic.json).
#
# Everything Apple-derived stays under $WORK (default: a temp dir); only counts
# are written to the repository.
set -eu
cd "$(dirname "$0")/.."
REPO=$PWD
: "${DEVELOPER_DIR:=/Applications/Xcode.app/Contents/Developer}"
export DEVELOPER_DIR
WORK=${WORK:-$(mktemp -d "${TMPDIR:-/tmp}/xjit-dyn.XXXXXX")}
mkdir -p "$WORK/bin" "$WORK/hostlib" "$WORK/cache" "$WORK/target" "$WORK/apps" "$WORK/out"
ROOT=$(xcrun simctl list runtimes -j | python3 -c '
import json, sys
rts = [r for r in json.load(sys.stdin)["runtimes"] if r.get("isAvailable") and "iOS" in r["name"]]
rts.sort(key=lambda r: [int(x) for x in r["version"].split(".")])
print(rts[-1]["runtimeRoot"])')

for src in modules/sable/fixtures/sim/*.m; do
  xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 \
    -framework Foundation "$src" -o "$WORK/bin/$(basename "$src" .m)"
done
sh scripts/build-sim-apps.sh "$WORK/apps" >/dev/null
cp /usr/lib/system/libsystem_kernel.dylib /usr/lib/system/libsystem_platform.dylib \
   /usr/lib/system/libsystem_pthread.dylib "$WORK/hostlib/"

docker run --rm --platform linux/arm64 -v "$REPO":/src -w /src -v "$WORK/target":/target \
  -e CARGO_TARGET_DIR=/target sable-arm-dev:latest cargo build --release -p sable
if ! docker image inspect sable-arm-perf:xjitcov >/dev/null 2>&1; then
  docker rm -f xjitcov-perf >/dev/null 2>&1 || true
  docker run --name xjitcov-perf --platform linux/arm64 sable-arm-dev:latest sh -c \
    'apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq linux-perf >/dev/null'
  docker commit xjitcov-perf sable-arm-perf:xjitcov >/dev/null
  docker rm xjitcov-perf >/dev/null
fi

cat > "$WORK/out/run.sh" <<'EOF'
#!/bin/sh
set -u
cd /out
echo 200000 > /proc/sys/kernel/perf_event_max_sample_rate
echo -1 > /proc/sys/kernel/perf_event_paranoid
run() { name=$1; shift
  perf record -q -e cpu-clock -F 20000 --all-user -o /out/$name.data -- "$@" > /out/$name.stdout 2> /out/$name.stderr
  echo "$name rc=$?"
  perf script -i /out/$name.data --show-mmap-events -F pid,tid,ip,dso 2>/dev/null > /out/$name.txt
}
S="/target/release/sable sim --root /sim/root"
$S /sim/bin/foundation_tool > /dev/null 2>&1   # builds the TPIDRRO rewrite index, not recorded
for i in 1 2 3 4 5; do run foundation_$i $S /sim/bin/foundation_tool; run runloop_$i $S /sim/bin/runloop_tool; done
SABLE_EXIT_AFTER=25 run uikit $S /sim/apps/UIKitTemplate.app/UIKitTemplate
SABLE_EXIT_AFTER=25 run swiftui $S /sim/apps/SandboxDemo.app/SandboxDemo
EOF
chmod +x "$WORK/out/run.sh"
docker run --rm --privileged --platform linux/arm64 -v "$WORK/target":/target:ro -v "$ROOT":/sim/root:ro \
  -v "$WORK/bin":/sim/bin:ro -v "$WORK/apps":/sim/apps:ro -v "$WORK/hostlib":/sim/hostlib:ro \
  -v "$WORK/cache":/sim/cache -v "$WORK/out":/out -e SABLE_SIM_HOST_LIBS=/sim/hostlib \
  -e SABLE_SIM_CACHE=/sim/cache sable-arm-perf:xjitcov /out/run.sh

O=$WORK/out
python3 scripts/xjit-coverage-dynamic.py --map "/sim/root=$ROOT" --map "/sim/hostlib=$WORK/hostlib" \
  --map "/sim/bin=$WORK/bin" --map "/sim/apps=$WORK/apps" \
  --cache "$ROOT/System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64" \
  --workload foundation_tool=$O/foundation_1.txt,$O/foundation_2.txt,$O/foundation_3.txt,$O/foundation_4.txt,$O/foundation_5.txt \
  --workload runloop_tool=$O/runloop_1.txt,$O/runloop_2.txt,$O/runloop_3.txt,$O/runloop_4.txt,$O/runloop_5.txt \
  --workload uikit_app=$O/uikit.txt --workload swiftui_app=$O/swiftui.txt \
  --scratch "$WORK" --out evidence/xjit/coverage-dynamic.json
echo "work dir: $WORK"
