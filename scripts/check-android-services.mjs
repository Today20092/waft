// Fails when Kotlin starts or stops a service from outside that service's own file.
// Stopping a foreground service before its start has run makes Android kill the app
// (ForegroundServiceDidNotStartInTimeException; 0.10.0-rc.5 crash-looped on it), so each
// service owns that bookkeeping in one function, such as `PresenceService.set`.
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

const CALL = /\b(startForegroundService|startService|stopService)\s*\(/g

/** Returns the 1-based line of each service start or stop in `source`, unless it declares a Service. */
export function strayServiceCalls(source) {
	if (/class\s+\w+[^{]*:\s*Service\s*\(/.test(source)) return []
	const code = source.replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*/g, (c) =>
		c.replace(/[^\n]/g, ' ')
	)
	return [...code.matchAll(CALL)].map(
		(m) => code.slice(0, m.index).split('\n').length
	)
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
	const files = execFileSync('git', ['ls-files', '*.kt'], { encoding: 'utf8' })
		.split('\n')
		.filter(Boolean)
	let failed = false
	for (const file of files) {
		for (const line of strayServiceCalls(readFileSync(file, 'utf8'))) {
			console.error(
				`${file}:${line}: start or stop a service only through its own function (e.g. PresenceService.set): stopping one before its start has run crashes the app.`
			)
			failed = true
		}
	}
	process.exit(failed ? 1 : 0)
}
