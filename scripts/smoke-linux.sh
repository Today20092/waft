#!/usr/bin/env bash
# Launches a built app on a headless Linux and checks where the device key goes:
# the Secret Service when it works, the data folder when it does not.
#   bash scripts/smoke-linux.sh <app>
# Needs xvfb, dbus, gnome-keyring and libsecret-tools.
set -euo pipefail

app=$(realpath "${1:?usage: smoke-linux.sh <app>}")
work=$(mktemp -d)

# A session bus that activates nothing, so only the daemons started below exist.
cat >"$work/bus.conf" <<'XML'
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
XML

fail() {
  echo "::error::$*"
  exit 1
}

# Runs the app for 20 seconds under its own bus, after the setup command.
# Sets `status` (124: it was still running), `$work/log` and `<home>/keyring`.
launch() { # <home> <setup command>
  mkdir -p "$1"
  # Runs inside the session, where `$0` is the app.
  # shellcheck disable=SC2016
  local session=$2'
    status=0
    timeout --kill-after=5 20 "$0" || status=$?
    timeout 10 secret-tool search --all service app.usewaft >"$HOME/keyring" 2>&1 || true
    exit "$status"'
  status=0
  env -u XDG_DATA_HOME -u XDG_CONFIG_HOME HOME="$1" XDG_RUNTIME_DIR="$(mktemp -d)" \
    xvfb-run -a dbus-run-session --config-file="$work/bus.conf" -- \
    bash -c "$session" "$app" >"$work/log" 2>&1 || status=$?
  # The next launch must start its own daemon, with the keyring locked.
  pkill -f gnome-keyring-daemon || true
  cat "$work/log"
}

running() {
  [ "$status" = 124 ] || fail "the app stopped with status $status"
}

key() {
  echo "$1/.local/share/app.usewaft.desktop/secrets/device-key.key"
}

no_keyring=':;'
unlocked='echo -n smoke | gnome-keyring-daemon --daemonize --unlock --components=secrets >/dev/null;'
# Not unlocked: an existing keyring stays shut (there is no prompter), and a
# fresh one has no default collection, so it refuses every write.
locked='gnome-keyring-daemon --daemonize --components=secrets >/dev/null;'

echo "== no Secret Service: the key goes to the data folder"
home=$work/plain
launch "$home" "$no_keyring"
running
grep -q 'waft: no OS keychain' "$work/log" || fail "no fallback log line"
[ "$(stat -c %s "$(key "$home")")" = 32 ] || fail "no 32-byte key in the data folder"

echo "== a Secret Service appears: the key moves into it"
launch "$home" "$unlocked"
running
[ ! -e "$(key "$home")" ] || fail "the key file is still there"
grep -q 'username = device-key' "$home/keyring" || fail "the key is not in the keyring"
cp "$home/keyring" "$work/first"
launch "$home" "$unlocked"
running
[ ! -e "$(key "$home")" ] || fail "a second launch wrote a key file"
diff <(grep -aoE '(created|modified) = .*' "$work/first") \
  <(grep -aoE '(created|modified) = .*' "$home/keyring") || fail "a second launch replaced the key"

echo "== the keyring is locked and stays locked: never a new identity"
launch "$home" "$locked"
[ ! -e "$(key "$home")" ] || fail "a second device key was made while the real one was locked"
grep -q "can't get this device's key" "$work/log" || fail "the app did not say why it stopped"

echo "== the keyring is missing: never a new identity"
launch "$home" "$no_keyring"
[ ! -e "$(key "$home")" ] || fail "a second device key was made while the keyring was missing"
grep -q "can't get this device's key" "$work/log" || fail "the app did not say why it stopped"

echo "== the keyring is back: the same key"
launch "$home" "$unlocked"
running
diff <(grep -aoE '(created|modified) = .*' "$work/first") \
  <(grep -aoE '(created|modified) = .*' "$home/keyring") || fail "the key was replaced"

echo "== locked, but a key file exists and nothing says the keyring has the key: use it"
rm "$(dirname "$(key "$home")")"/*.in-keyring
mkdir -p "$(dirname "$(key "$home")")"
head -c 32 /dev/urandom >"$(key "$home")"
cp "$(key "$home")" "$work/file.key"
launch "$home" "$locked"
running
grep -q 'waft: the OS keychain is unavailable' "$work/log" || fail "no fallback log line"
cmp "$(key "$home")" "$work/file.key" || fail "the key file changed"

echo "== a Secret Service that refuses writes: fall back and keep that key"
home=$work/refusing
launch "$home" "$locked"
running
grep -q 'waft: the OS keychain refused' "$work/log" || fail "no fallback log line"
cp "$(key "$home")" "$work/refused.key"
launch "$home" "$locked"
running
cmp "$(key "$home")" "$work/refused.key" || fail "the key changed between launches"

echo "Linux keyring checks passed"
