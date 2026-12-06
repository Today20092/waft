#!/usr/bin/env bash
# Build Waft for the iOS Simulator, run it and take screenshots. Needs a Mac
# with Xcode; CI runs it (.github/workflows/ios.yml). Usage:
#   scripts/ios-sim.sh build|boot|install|run|stop|home|front|shot <name>|tap <x> <y>|open <url>|logs|data
#   (several steps in a row: scripts/ios-sim.sh boot install run "shot launch")
# Env: WAFT_SIM=<udid> picks the Simulator (default: the first available iPhone).
#      WAFT_LOGS=<folder> (default .waft-logs, git-ignored) gets screenshots and logs.
set -euo pipefail

cd "$(dirname "$0")/.."
BUNDLE=app.usewaft.ios
LOGS=${WAFT_LOGS:-.waft-logs}
mkdir -p "$LOGS"

sim() {
	if [ -z "${WAFT_SIM:-}" ]; then
		WAFT_SIM=$(xcrun simctl list devices available -j | python3 -c '
import json, sys
devices = json.load(sys.stdin)["devices"]
print(next(d["udid"] for runtime, ds in sorted(devices.items(), reverse=True)
           if "iOS" in runtime for d in ds if d["name"].startswith("iPhone")))')
	fi
	echo "$WAFT_SIM"
}

build() {
	pnpm ios build --target aarch64-sim --debug --ci
}

app() {
	find src-tauri/gen/apple/build "$HOME/Library/Developer/Xcode/DerivedData" \
		-path '*iphonesimulator*' -name Waft.app -type d -prune 2>/dev/null | head -1
}

boot() {
	local id
	id=$(sim)
	xcrun simctl boot "$id" 2>/dev/null || true
	xcrun simctl bootstatus "$id" -b >/dev/null
	echo "booted $id"
}

install() {
	local path
	path=$(app)
	[ -n "$path" ] || { echo "no Waft.app for the Simulator; run build first" >&2; exit 1; }
	xcrun simctl install "$(sim)" "$path"
}

# Relaunches and waits for the UI to settle.
run() {
	xcrun simctl launch --terminate-running-process "$(sim)" "$BUNDLE"
	sleep "${WAFT_SETTLE:-15}"
}

# Quits the app (to test a link that launches it).
stop() {
	xcrun simctl terminate "$(sim)" "$BUNDLE" 2>/dev/null || true
}

# Leaves the app for Settings, as switching apps does: Waft goes to the
# background. (idb's HOME button takes ~20 s here.)
home() {
	xcrun simctl launch "$(sim)" com.apple.Preferences >/dev/null
	sleep "${WAFT_SETTLE:-3}"
}

# Brings the running app back without relaunching it.
front() {
	xcrun simctl launch "$(sim)" "$BUNDLE" >/dev/null
	sleep "${WAFT_SETTLE:-3}"
}

shot() {
	xcrun simctl io "$(sim)" screenshot "$LOGS/$1.png" >/dev/null
	echo "$LOGS/$1.png"
}

# Taps at x y in points (a screenshot's pixels divided by the screen's scale,
# 3 on current iPhones). Needs idb: brew install facebook/fb/idb-companion; pipx install fb-idb.
tap() {
	# A short press: iOS's own alerts ignore an instant tap.
	idb ui tap --udid "$(sim)" --duration 0.15 "$1" "$2"
	sleep "${WAFT_SETTLE:-3}"
}

# Opens a URL the way a tapped link would (waft://… or a file:// URL).
# A cold start sometimes times out in CI (#194): wait for the Simulator to
# finish booting, then try up to 3 times.
open() {
	local id try
	id=$(sim)
	xcrun simctl bootstatus "$id" >/dev/null
	for try in 1 2 3; do
		xcrun simctl openurl "$id" "$1" && break
		[ "$try" -lt 3 ] || exit 1
		echo "openurl failed (try $try), retrying" >&2
		sleep 5
	done
	sleep "${WAFT_SETTLE:-5}"
}

# The app's own log (Rust, via tauri-plugin-log) into waft.log, and the system
# log for the app (WebKit, UIKit) for the last 10 minutes into ios.log.
logs() {
	find "$(data)" -name '*.log' -exec cat {} + >"$LOGS/waft.log" 2>/dev/null || true
	find "$(data)" -name '*.log' >&2 || true
	xcrun simctl spawn "$(sim)" log show --last 10m --style compact \
		--predicate 'process == "Waft"' >"$LOGS/ios.log" || true
	echo "$LOGS/waft.log $LOGS/ios.log"
}

# The app's data folder (Documents holds received files).
data() {
	xcrun simctl get_app_container "$(sim)" "$BUNDLE" data
}

[ $# -gt 0 ] || set -- build boot install run "shot launch"
for step in "$@"; do
	# shellcheck disable=SC2086 # "shot launch" splits into a step and its argument
	$step
done
