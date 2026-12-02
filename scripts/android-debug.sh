#!/usr/bin/env bash
# Build, install and launch a debug APK on a phone over adb (USB or wireless),
# then save logs for debugging. Usage:
#   scripts/android-debug.sh [build|install|run|logs|pull]   (default: build+install+run+logs)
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

install() { adb install -r "$APK"; }

run() {
	adb logcat -c
	adb shell am force-stop "$PKG"
	adb shell am start -n "$PKG/.MainActivity" >/dev/null
	echo "launched; pid $(adb shell pidof "$PKG" || echo '?')"
}

# Streams this app's logcat (Rust, plugin-log, webview, crashes) to the terminal and a file.
logs() {
	local file
	file="$LOGS/logcat-$(date +%Y%m%d-%H%M%S).txt"
	echo "logging to $file (Ctrl+C to stop)"
	adb logcat -v threadtime \
		RustStdoutStderr:V Tauri:V Tauri/Console:V Tauri/Plugin:V chromium:W \
		AndroidRuntime:E DEBUG:V libc:F WifiService:I '*:S' | tee "$file"
}

# Copies the app's own log file and recent crash dumps off the phone.
pull() {
	local dir
	dir="$LOGS/pulled-$(date +%Y%m%d-%H%M%S)"
	mkdir -p "$dir"
	adb exec-out run-as "$PKG" sh -c 'cat files/../cache/../app_logs/*.log 2>/dev/null; find . -name "*.log" -path "*logs*" -exec cat {} +' > "$dir/app.log" || true
	adb logcat -d -b crash > "$dir/crash.txt"
	adb exec-out screencap -p > "$dir/screen.png"
	echo "saved to $dir"
}

case "${1:-all}" in
	build) build ;;
	install) install ;;
	run) run ;;
	logs) logs ;;
	pull) pull ;;
	all) build && install && run && logs ;;
	*) echo "unknown step: $1" >&2; exit 2 ;;
esac
