#!/usr/bin/env bash
# Checks in the built files that Waft Dev and the real app stay apart (docs/android.md). CI runs
# it after each build. Usage: scripts/check-waft-dev.sh dev|release <apk>
# It also reads dist/, the UI that build packed.
set -euo pipefail

kind=$1 apk=$2
newest() { printf '%s\n' "$ANDROID_HOME"/build-tools/*/"$1" | sort -V | tail -n 1; }
badging=$("$(newest aapt2)" dump badging "$apk")
# The label of the Developer section's field, in src/components/sections/settings/Developer.tsx.
section=no
if grep -rqF 'Test update feed' dist; then section=yes; fi

expect() {
	if [ "$2" != "$3" ]; then
		echo "::error::$apk ($kind): $1 is '$2', not '$3'."
		exit 1
	fi
	echo "$1: $2"
}
is() { if grep -q "$1" <<< "$badging"; then echo yes; else echo no; fi; }
name=$(sed -n "s/^package: name='\([^']*\)'.*/\1/p" <<< "$badging")
label=$(sed -n "s/^application-label:'\(.*\)'$/\1/p" <<< "$badging")

case $kind in
	dev)
		expect package "$name" app.usewaft.android.dev
		expect name "$label" 'Waft Dev'
		expect debuggable "$(is '^application-debuggable')" yes
		expect 'Developer section' "$section" yes
		# The key in src-tauri/gen/android/app/waft-dev.p12: another one can't update an installed Waft Dev.
		cert=$("$(newest apksigner)" verify --print-certs "$apk" | sed -n 's/.*certificate SHA-256 digest: //p')
		expect 'signing key' "$cert" 481bd95c27d27c00f97b99e19a570dc02dfc31cd618fdb5ff50d87fbaa061ab6
		;;
	release)
		expect package "$name" app.usewaft.android
		expect name "$label" Waft
		expect debuggable "$(is '^application-debuggable')" no
		expect 'Developer section' "$section" no
		;;
	*) echo "usage: $0 dev|release <apk>" >&2; exit 2 ;;
esac
