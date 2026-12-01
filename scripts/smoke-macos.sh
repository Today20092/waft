#!/usr/bin/env bash
# Checks a built .dmg: both architectures, the ad-hoc signature, the local
# network strings, and that the app starts and keeps its key in the keychain.
#   bash scripts/smoke-macos.sh <Waft.dmg>
set -euo pipefail

dmg=${1:?usage: smoke-macos.sh <dmg>}
work=$(mktemp -d)

fail() {
  echo "::error::$*"
  exit 1
}

hdiutil attach "$dmg" -mountpoint "$work/dmg" -nobrowse -readonly
cp -R "$work/dmg/Waft.app" "$work/"
hdiutil detach "$work/dmg"
app=$work/Waft.app

lipo "$app/Contents/MacOS/waft" -verify_arch arm64 x86_64
codesign --verify --deep --strict "$app"
codesign -dv "$app" 2>&1 | tee "$work/signature"
grep -q 'Signature=adhoc' "$work/signature" || fail "the app is not ad-hoc signed"

plist=$app/Contents/Info.plist
plutil -extract NSLocalNetworkUsageDescription raw "$plist"
plutil -extract NSBonjourServices json -o - "$plist" | grep -q '"_waft._udp"' ||
  fail "NSBonjourServices does not list _waft._udp"

"$app/Contents/MacOS/waft" >"$work/log" 2>&1 &
pid=$!
sleep 20
cat "$work/log"
kill -0 "$pid" || fail "the app stopped"
kill "$pid"
security find-generic-password -s app.usewaft -a device-key || fail "no device key in the keychain"

echo "macOS checks passed"
