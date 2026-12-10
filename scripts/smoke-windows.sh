#!/usr/bin/env bash
# Installs a built NSIS installer silently (per user, as the updater does),
# checks the "Send with Waft" Explorer entry, and that the app starts and keeps running.
#   bash scripts/smoke-windows.sh <Waft-setup.exe>
set -euo pipefail

installer=${1:?usage: smoke-windows.sh <installer.exe>}
# Git Bash would turn the registry path's backslashes and /S into file paths.
export MSYS_NO_PATHCONV=1
work=$(mktemp -d)

fail() {
  echo "::error::$*"
  exit 1
}

"$installer" /S
app="$LOCALAPPDATA/Waft/waft.exe"
[ -f "$app" ] || { ls -la "$LOCALAPPDATA/Waft" || true; fail "no $app after a silent install"; }

reg query 'HKCU\Software\Classes\*\shell\Waft\command' /ve | tee "$work/reg"
grep -qi 'waft.exe' "$work/reg" || fail "the Send with Waft entry does not run waft.exe"

"$app" >"$work/log" 2>&1 &
pid=$!
sleep 20
cat "$work/log"
kill -0 "$pid" || fail "the app stopped"
kill "$pid"

echo "Windows checks passed"
