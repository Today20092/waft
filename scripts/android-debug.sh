#!/usr/bin/env bash
# Build, install and launch a debug APK on a phone over adb (USB or wireless),
# then save logs for debugging. Usage:
#   scripts/android-debug.sh [build|install|run|logs|shot|pull]   (default: build+install+run)
# Env: WAFT_DEVICE=<adb serial or ip:port> picks the phone when several are attached.
#      WAFT_LOGS=<folder> (default .waft-logs, git-ignored).
set -euo pipefail

cd "$(dirname "$0")/.."
PKG=app.usewaft.android
APK=src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
LOGS=${WAFT_LOGS:-.waft-logs}
mkdir -p "$LOGS"
adb() { command adb ${WAFT_DEVICE:+-s "$WAFT_DEVICE"} "$@"; }

build() {
	: "${ANDROID_HOME:=$LOCALAPPDATA/Android/Sdk}"
	: "${NDK_HOME:=$(ls -d "$ANDROID_HOME"/ndk/* | tail -1)}"
	export ANDROID_HOME NDK_HOME
	export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-C:/Users/User/.cache/waft-target}
	export CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_INCREMENTAL=0
	pnpm tauri android build --debug --apk --target aarch64
}

# From the home screen: Samsung kills Waft if it is in front during install (#45).
install() {
	adb shell input keyevent KEYCODE_HOME
	adb install -r "$APK"
}

run() {
	adb logcat -c
	adb shell am force-stop "$PKG"
	adb shell am start -n "$PKG/.MainActivity" >/dev/null
	echo "launched; pid $(adb shell pidof "$PKG" || echo '?')"
}

# Streams everything this app logs (Rust by module, webview, crashes) to the
# terminal and a file. Follows the app's uid, so it survives restarts.
logs() {
	local file uid
	file="$LOGS/logcat-$(date +%Y%m%d-%H%M%S).txt"
	uid=$(adb shell pm list packages -U "$PKG" 2>/dev/null | tr -d '\r' | sed -n 's/.*uid://p' | head -1)
	if [ -z "$uid" ]; then echo "$PKG is not installed: install first" >&2; exit 1; fi
	echo "logging uid $uid to $file (Ctrl+C to stop)"
	adb logcat -b main,system,crash -v threadtime --uid="$uid" | tee "$file"
}

# Saves a screenshot shrunk to 720 px wide (a full-size one costs ~4x the
# tokens to read) and prints its path. Needs the phone unlocked.
shot() {
	local file=${1:-$LOGS/shot-$(date +%Y%m%d-%H%M%S).png}
	adb exec-out screencap -p > "$file"
	if command -v magick >/dev/null; then magick "$file" -resize '720x>' "$file"; fi
	echo "$file"
}

# Copies the app's own log file and recent crash dumps off the phone.
pull() {
	local dir
	dir="$LOGS/pulled-$(date +%Y%m%d-%H%M%S)"
	mkdir -p "$dir"
	adb exec-out run-as "$PKG" cat logs/Waft.log > "$dir/Waft.log" || true
	adb logcat -d -b crash > "$dir/crash.txt"
	shot "$dir/screen.png" >/dev/null
	echo "saved to $dir"
}

case "${1:-all}" in
	build) build ;;
	install) install ;;
	run) run ;;
	logs) logs ;;
	shot) shot "${2:-}" ;;
	pull) pull ;;
	# No logs: it streams until Ctrl+C, so an agent would never get control back.
	all) build && install && run ;;
	*) echo "unknown step: $1" >&2; exit 2 ;;
esac
