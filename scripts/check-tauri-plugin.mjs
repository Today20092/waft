// Fails when anything but comments sits between a `@TauriPlugin(...)` annotation and its class.
// Tauri then can't load the plugin on Android (PR #88 shipped that way in rc.4).
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

/** Returns the 1-based line of each misplaced annotation in `source`. */
export function misplacedPlugins(source) {
	const bad = []
	for (const match of source.matchAll(/@TauriPlugin\b/g)) {
		let i = match.index + match[0].length
		while (/\s/.test(source[i] ?? '')) i++
		if (source[i] === '(') {
			let depth = 0
			for (; i < source.length; i++) {
				if (source[i] === '(') depth++
				else if (source[i] === ')' && --depth === 0) break
			}
			i++
		}
		const rest = source
			.slice(i)
			.replace(/^(\s|\/\/[^\n]*|\/\*[\s\S]*?\*\/)*/, '')
		if (!/^((public|internal|open|final)\s+)*class\b/.test(rest)) {
			bad.push(source.slice(0, match.index).split('\n').length)
		}
	}
	return bad
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
	const files = execFileSync('git', ['ls-files', '*.kt'], { encoding: 'utf8' })
		.split('\n')
		.filter(Boolean)
	let failed = false
	for (const file of files) {
		for (const line of misplacedPlugins(readFileSync(file, 'utf8'))) {
			console.error(
				`${file}:${line}: put the class directly after @TauriPlugin(...), or Android can't load the plugin.`
			)
			failed = true
		}
	}
	process.exit(failed ? 1 : 0)
}
