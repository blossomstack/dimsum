#!/bin/sh
# Runs the UI tests on one of the two shared simulators, one run at a time on this Mac.
# Usage: apple/ui-test.sh tv|ios [--full] [xcodebuild options, e.g. -only-testing:DimsumUITests/Tour]
#   default: the smoke test (~1–2 min); --full: every test, before merging.
# Waits for any other run (from any checkout) to finish, starts a fresh test server, runs the
# tests on "Dimsum TV" or "Dimsum iPhone" (made if missing), and stops the server.
# Screenshots, the log and the result bundle go to apple/build/ui-tests/<platform>-<time>/.
set -eu
apple=$(cd "$(dirname "$0")" && pwd)
cache=${DIMSUM_CACHE:-$HOME/Library/Caches/dimsum}

usage() { sed -n '3,4p' "$0" | sed 's/^# //' >&2; exit 2; }
[ $# -ge 1 ] || usage
platform=$1; shift
case $platform in
    tv) scheme=DimsumTV; bundle=DimsumTVUITests; smoke=$bundle/TVTour/testSmoke
        sim="Dimsum TV"; other="Dimsum iPhone"; os=tvOS
        type=com.apple.CoreSimulator.SimDeviceType.Apple-TV-4K-3rd-generation-1080p ;;
    ios) scheme=Dimsum; bundle=DimsumUITests; smoke=$bundle/Smoke/testSmoke
        sim="Dimsum iPhone"; other="Dimsum TV"; os=iOS
        type=com.apple.CoreSimulator.SimDeviceType.iPhone-17 ;;
    *) usage ;;
esac
full=false
if [ "${1:-}" = --full ]; then full=true; shift; fi
filter=
case " $* " in *" -only-testing"*) ;; *) $full || filter=-only-testing:$smoke ;; esac

# One run at a time, machine-wide: a mkdir lock holding the owner's pid and checkout.
lock=$cache/ui-test.lock
mkdir -p "$cache"
waited=false
until mkdir "$lock" 2> /dev/null; do
    holder=$(cat "$lock/pid" 2> /dev/null || true)
    if [ -n "$holder" ] && ! kill -0 "$holder" 2> /dev/null; then
        echo "Removing a stale lock from pid $holder."
        rm -rf "$lock"
        continue
    fi
    if ! $waited; then
        echo "Waiting for another UI test run to finish: $(cat "$lock/who" 2> /dev/null || echo "pid $holder")"
        echo "(lock: $lock)"
        waited=true
    fi
    sleep 5
done
echo $$ > "$lock/pid"
echo "pid $$, $platform, $(dirname "$apple"), since $(date '+%H:%M:%S')" > "$lock/who"
$waited && echo "Got the lock."

run=$apple/build/ui-tests/$platform-$(date +%Y%m%d-%H%M%S)
data=$(mktemp -d /tmp/dimsum-ui-server.XXXXXX)
mkdir -p "$run/shots"
server=
cleanup() {
    rc=$?
    if [ -n "$server" ]; then kill "$server" 2> /dev/null; wait "$server" 2> /dev/null || true; fi
    rm -rf "$data"
    if [ "$(cat "$lock/pid" 2> /dev/null)" = $$ ]; then rm -rf "$lock"; fi
    exit $rc
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# The shared simulator, made on first use from the newest runtime.
udid() {
    xcrun simctl list devices -j | python3 -c '
import sys, json
for rt, ds in json.load(sys.stdin)["devices"].items():
    for d in ds:
        if d["name"] == sys.argv[1] and d["isAvailable"]: print(d["udid"]); raise SystemExit' "$1"
}
id=$(udid "$sim")
if [ -z "$id" ]; then
    runtime=$(xcrun simctl list runtimes -j | python3 -c '
import sys, json
rts = [r for r in json.load(sys.stdin)["runtimes"] if r["platform"] == sys.argv[1] and r["isAvailable"]]
print(max(rts, key=lambda r: [int(x) for x in r["version"].split(".")])["identifier"])' "$os")
    echo "Making the simulator \"$sim\"."
    id=$(xcrun simctl create "$sim" "$type" "$runtime")
fi
# Keep at most one Dimsum simulator running.
otherid=$(udid "$other")
[ -n "$otherid" ] && xcrun simctl shutdown "$otherid" 2> /dev/null || true
xcrun simctl bootstatus "$id" -b > /dev/null
# Start from a fresh install: no sign-in or server kept from an earlier run.
xcrun simctl uninstall "$id" app.blossomstack.dimsum 2> /dev/null || true

port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("", 0)); print(s.getsockname()[1])')
"$apple/test-server.sh" "$data" "$port" > "$run/server.log" 2>&1 &
server=$!
until grep -q "^Test server at" "$run/server.log"; do
    kill -0 "$server" 2> /dev/null || { cat "$run/server.log"; echo "The test server didn't start." >&2; exit 1; }
    sleep 0.5
done

cd "$apple"
xcodegen generate --use-cache --quiet
echo "Testing $scheme on \"$sim\" ($([ -n "$filter" ] && echo smoke || echo "${*:-full}")), server :$port; log: $run/xcodebuild.log"
start=$(date +%s)
status=0
TEST_RUNNER_DIMSUM_TEST_SERVER=http://localhost:$port TEST_RUNNER_DIMSUM_SHOTS=$run/shots \
    xcodebuild test -project Dimsum.xcodeproj -scheme "$scheme" -destination "id=$id" \
    -derivedDataPath "$apple/build/DerivedData" -resultBundlePath "$run/result.xcresult" \
    $filter "$@" > "$run/xcodebuild.log" 2>&1 || status=$?
grep -E "^Test Case .*(passed|failed)|:[0-9]+: error:|^\*\* TEST" "$run/xcodebuild.log" || true
echo "$(( $(date +%s) - start ))s; screenshots in $run/shots"
exit $status
