#!/usr/bin/env bash
# Checks a built .dmg: both architectures, the ad-hoc signature, the local
# network strings, and that the app starts and moves a device key from the
# keychain (where 0.8.0 kept it) into its data folder.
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

# A key as 0.8.0 left it, in a keychain whose password this script knows: a
# key added by `security` is fenced to Apple tools (its partition list), and
# only that password can open it to Waft, so CI gets no password prompt.
key=$(openssl rand -hex 32)
kc=$work/smoke.keychain-db
security create-keychain -p smoke "$kc"
security unlock-keychain -p smoke "$kc"
security list-keychains -d user -s "$kc" $(security list-keychains -d user | tr -d '"')
security default-keychain -d user -s "$kc"
security add-generic-password -A -s app.usewaft -a device-key -X "$key" "$kc"
cdhash=$(codesign -dvvv "$app" 2>&1 | sed -n 's/^CDHash=//p')
security set-generic-password-partition-list -S "apple-tool:,apple:,unsigned:,cdhash:$cdhash" \
  -s app.usewaft -a device-key -k smoke "$kc" >/dev/null
file="$HOME/Library/Application Support/app.usewaft.desktop/secrets/device-key.key"
rm -f "$file"

"$app/Contents/MacOS/waft" >"$work/log" 2>&1 &
pid=$!
sleep 20
cat "$work/log"
kill -0 "$pid" || fail "the app stopped"
[ -f "$file" ] || sample "$pid" 1 2>/dev/null | grep -iE 'keychain|secitem|keyring' | head -20 || true
kill "$pid"

[ -f "$file" ] || fail "no device key in the data folder"
[ "$(xxd -p -c 256 "$file")" = "$key" ] || fail "the moved key changed"
[ "$(stat -f %Lp "$file")" = 600 ] || fail "the key file is readable by others"
if security find-generic-password -s app.usewaft -a device-key >/dev/null 2>&1; then
  fail "the key is still in the keychain"
fi

echo "macOS checks passed"
