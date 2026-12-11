#!/usr/bin/env bash
# Runs a command that downloads things, and runs it again when the download failed, so a network
# blip doesn't read as a broken change. Any other failure stops at once.
#   bash scripts/ci-retry.sh pnpm exec playwright install --with-deps chromium
set -uo pipefail
transient='(status code:? ?|HTTP |error:? |server responded with )(408|429|50[0234])|(408|429|50[0234]) (Too Many|Request Time|Internal Server|Bad Gateway|Service Unav|Gateway Time)|too many requests|(connect|connection|read|operation|request) timed out|timeout exceeded|connection (reset|refused|closed)|could not resolve|temporary failure (in name resolution|resolving)|unable to connect|failed to fetch|could not (GET|HEAD) |premature end|ECONNRESET|ETIMEDOUT|EAI_AGAIN|ENOTFOUND|socket hang up|download failed'
log=$(mktemp)
trap 'rm -f "$log"' EXIT
# The long wait is for Maven Central, which answers a busy runner with 429 for minutes.
for wait in ${CI_RETRY_WAITS:-15 60 240} stop; do
	"$@" 2>&1 | tee "$log"
	status=${PIPESTATUS[0]}
	[[ $status -eq 0 ]] && exit 0
	[[ $wait == stop ]] && break
	grep -qiE "$transient" "$log" || break
	echo "::warning::A download failed; trying again in ${wait}s: $*"
	sleep "$wait"
done
exit "$status"
