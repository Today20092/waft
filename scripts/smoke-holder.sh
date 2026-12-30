#!/usr/bin/env bash
# Runs a built waft-holder image from the Compose example, as docs/headless-holder.md
# does, and checks its safety settings, its commands, and backup and restore.
#   docker build -f crates/waft-holder/Dockerfile -t waft-holder . && bash scripts/smoke-holder.sh
# Uses its own Compose project, so a holder that runs here already is left alone.
set -euo pipefail

export COMPOSE_PROJECT_NAME=waft-holder-smoke
compose() { docker compose -f "$(dirname "$0")/../crates/waft-holder/compose.yaml" "$@"; }
holder() { compose exec -T waft-holder waft-holder "$@"; }
fail() {
  echo "::error::$*"
  compose logs || true
  exit 1
}
# The guide's own image for reading the volume: pinned, and with no network.
alpine=alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e
work=$(mktemp -d)
trap 'compose down -v --timeout 10 >/dev/null 2>&1; rm -rf "$work"' EXIT

# No relay and no phone is needed for the link itself.
timeout --signal=TERM 60 docker compose -f "$(dirname "$0")/../crates/waft-holder/compose.yaml" \
  run --rm -T --name waft-holder-smoke-init waft-holder init >"$work/init" 2>&1 &
for _ in $(seq 40); do
  grep -q 'https://.*/pair' "$work/init" && break
  sleep 1
done
grep -q 'https://.*/pair' "$work/init" || fail "init printed no link: $(sed 's/https:.*/<link>/' "$work/init")"
docker stop waft-holder-smoke-init >/dev/null
wait || true
echo "ok  init prints a link"

compose up -d --no-build --wait --wait-timeout 90 || fail "not healthy"
id=$(compose ps -q waft-holder)
echo "ok  healthy"

inspect() { docker inspect -f "$1" "$id"; }
[[ $(inspect '{{.Config.User}}') == 65532:65532 ]] || fail "runs as $(inspect '{{.Config.User}}')"
[[ $(inspect '{{.HostConfig.ReadonlyRootfs}}') == true ]] || fail "the root filesystem is writable"
[[ $(inspect '{{range .Mounts}}{{.Destination}} {{end}}') == '/data ' ]] || fail "more than one volume"
echo "ok  non-root, read-only, one volume"

status=$(holder status --json)
jq -e '.heldSends == 0 and .freeBytes > 0 and .contacts.myDevices == 0' <<<"$status" >/dev/null || fail "status: $status"
[[ $(holder prune --json) == '{"pruned":{"bytes":0,"leftovers":0,"sends":0}}' ]] || fail "prune"
code=0
refused=$(holder prune --all --json 2>&1) || code=$?
[[ $code == 1 && $refused == *not_confirmed* ]] || fail "prune --all without --force: $code $refused"
holder prune --all --force >/dev/null || fail "prune --all --force"
echo "ok  status and prune"

key() { docker run --rm --network none -v "${COMPOSE_PROJECT_NAME}_data:/data:ro" "$alpine" sha256sum /data/device-key.secret; }
before=$(key)
compose stop
[[ $(inspect '{{.State.ExitCode}}') == 0 ]] || fail "stopped with $(inspect '{{.State.ExitCode}}')"
docker run --rm --network none -v "${COMPOSE_PROJECT_NAME}_data:/data:ro" -v "$work:/backup" "$alpine" \
  tar czf /backup/holder.tar.gz -C /data .
compose down -v
docker run --rm --network none -v "${COMPOSE_PROJECT_NAME}_data:/data" -v "$work:/backup:ro" "$alpine" \
  tar xzpf /backup/holder.tar.gz -C /data
compose up -d --no-build --wait --wait-timeout 90 || fail "not healthy after the restore"
[[ $(key) == "$before" ]] || fail "the restored holder has another key"
echo "ok  stops cleanly, and a backup restores the same holder"
