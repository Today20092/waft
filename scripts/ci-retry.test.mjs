// @vitest-environment node
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, test } from 'vitest'

/** Runs a command that prints `message` and fails until its `passOn`th run. */
function retry(message, passOn) {
	const dir = mkdtempSync(join(tmpdir(), 'waft-retry-'))
	const runs = join(dir, 'runs').replaceAll('\\', '/')
	const { status } = spawnSync(
		'bash',
		[
			'scripts/ci-retry.sh',
			'bash',
			'-c',
			`echo run >> "${runs}"; [ "$(wc -l < "${runs}")" -ge ${passOn} ] && exit 0; echo "${message}"; exit 7`,
		],
		{ env: { ...process.env, CI_RETRY_WAITS: '0 0' } }
	)
	const count = readFileSync(runs, 'utf8').trim().split('\n').length
	rmSync(dir, { recursive: true })
	return { status, count }
}

test.each([
	"Could not GET 'https://repo.maven.apache.org/x.pom'. Received status code 429 from server: Too Many Requests",
	'E: Failed to fetch http://azure.archive.ubuntu.com/x.deb  Connection timed out',
	'Error: Download failed: server returned code 503 body',
	'Error: read ECONNRESET',
])('tries again after: %s', (message) => {
	expect(retry(message, 3)).toEqual({ status: 0, count: 3 })
})

test('gives up after three tries, with the command’s own exit code', () => {
	expect(retry('HTTP 429', 9)).toEqual({ status: 7, count: 3 })
})

test('fails a broken build at once', () => {
	expect(retry('error[E0429]: 503 errors in lib.rs', 9)).toEqual({
		status: 7,
		count: 1,
	})
})
