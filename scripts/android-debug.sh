#!/usr/bin/env bash
# Build, install and launch a debug APK on a phone over adb (USB or wireless),
# then save logs for debugging. Usage:
#   scripts/android-debug.sh [build|install|run|logs|shot|pull|smoke]   (default: build+install+run)
# Env: WAFT_DEVICE=<adb serial or ip:port> picks the phone when several are attached.
#      WAFT_LOGS=<folder> (default .waft-logs, git-ignored).
#      WAFT_TARGET=x86_64 builds for an emulator (default aarch64, a phone).
#      WAFT_DEV=1 builds and drives Waft Dev (app.usewaft.android.dev), beside the real Waft.
set -euo pipefail

cd "$(dirname "$0")/.."
PKG=app.usewaft.android
if [ -n "${WAFT_DEV:-}" ]; then PKG=$PKG.dev; fi
ACTIVITY="$PKG/app.usewaft.android.MainActivity"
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
	pnpm tauri android build --debug --apk --target "${WAFT_TARGET:-aarch64}"
}

# From the home screen: Samsung kills Waft if it is in front during install (#45).
install() (
	# Both builds share the output path. Install exactly the bytes we checked.
	local sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$LOCALAPPDATA/Android/Sdk}} aapt actual dir
	dir=$(mktemp -d) || exit 1
	trap 'rm -f "$dir/waft.apk"; rmdir "$dir"' EXIT
	cp "$APK" "$dir/waft.apk" || exit 1
	for aapt in "$sdk"/build-tools/*/aapt{,.exe}; do
		if [ -x "$aapt" ]; then break; fi
	done
	actual=$("$aapt" dump badging "$dir/waft.apk" | sed -n "s/^package: name='\([^']*\)'.*/\1/p") || exit 1
	if [ "$actual" != "$PKG" ]; then
		echo "Expected $PKG, found ${actual:-unknown package}. Rebuild with the intended WAFT_DEV setting." >&2
		exit 1
	fi
	adb shell input keyevent KEYCODE_HOME
	adb install -r "$dir/waft.apk"
)

run() {
	adb logcat -c
	adb shell am force-stop "$PKG"
	adb shell am start -n "$ACTIVITY" >/dev/null
	echo "launched; pid $(adb shell pidof "$PKG" || echo '?')"
}

# Does the app start and stay up for 30 s? CI runs this on an emulator. It uses the emulator unless
# WAFT_DEVICE says otherwise, so a phone that happens to be attached is left alone.
smoke() {
	WAFT_DEVICE=${WAFT_DEVICE:-emulator-5554}
	local pid start now out
	out="$LOGS/smoke.txt"
	install
	adb logcat -b all -c || true
	adb shell am force-stop "$PKG"
	adb shell am start -W -n "$ACTIVITY"
	pid=$(adb shell pidof "$PKG" | tr -d '\r' || true)
	start=$pid
	# pidof can list a second, short-lived process at launch (#719): keep only
	# the PIDs that are still there, so one that goes away is no crash.
	for _ in $(seq 10); do
		sleep 3
		now=$(adb shell pidof "$PKG" | tr -d '\r' || true)
		pid=$(for p in $pid; do case " $now " in *" $p "*) printf '%s ' "$p" ;; esac; done)
		pid=${pid% }
		if [ -z "$pid" ]; then break; fi
	done
	adb logcat -d -b main,system,crash > "$out"
	shot "$LOGS/smoke.png" >/dev/null
	# A restarted or dead process crashed; a panic in a background thread leaves it running.
	if [ -z "$pid" ] || grep -q 'panic: panicked at' "$out"; then
		{ grep -E 'FATAL EXCEPTION| E AndroidRuntime|panic: |Fatal signal' "$out" || true; } | tail -40 >&2
		echo "$PKG did not stay up (pid '$start', then '$now'). Full log: $out" >&2
		exit 1
	fi
	echo "$PKG stayed up for 30 s (pid $pid). Screenshot: $LOGS/smoke.png"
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
	smoke) smoke ;;
	# No logs: it streams until Ctrl+C, so an agent would never get control back.
	all) build && install && run ;;
	*) echo "unknown step: $1" >&2; exit 2 ;;
esac
