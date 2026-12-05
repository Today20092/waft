// Cargo.toml rules from AGENTS.md: every `[patch]` entry says why beside it, and the core
// stays free of Tauri so the browser build and the shell share one core.
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

/** Returns the 1-based line of each `[patch.*]` entry with no `#` comment directly above it. */
export function unexplainedPatches(manifest) {
	const lines = manifest.split('\n')
	const bad = []
	let inPatch = false
	lines.forEach((raw, i) => {
		const line = raw.trim()
		if (line.startsWith('[')) {
			inPatch = /^\[patch\./.test(line)
			return
		}
		if (!inPatch || !/^[\w-]+\s*=/.test(line)) return
		// The first entry may borrow the comment above its section header.
		let j = i - 1
		if (lines[j]?.trim().startsWith('[patch.')) j--
		if (!lines[j]?.trim().startsWith('#')) bad.push(i + 1)
	})
	return bad
}

/** Returns the 1-based line of each `tauri*` dependency in a manifest. */
export function tauriDependencies(manifest) {
	return manifest
		.split('\n')
		.flatMap((line, i) => (/^\s*tauri[\w-]*\s*=/.test(line) ? [i + 1] : []))
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
	const errors = [
		...unexplainedPatches(readFileSync('Cargo.toml', 'utf8')).map(
			(line) =>
				`Cargo.toml:${line}: say why this crate is patched in a # comment directly above it (the upstream fix it carries, and when to drop it).`
		),
		...tauriDependencies(
			readFileSync('crates/waft-core/Cargo.toml', 'utf8')
		).map(
			(line) =>
				`crates/waft-core/Cargo.toml:${line}: waft-core has no Tauri; put shell code in src-tauri behind a Platform or Storage adapter (ADR 0003).`
		),
	]
	for (const error of errors) console.error(error)
	process.exit(errors.length ? 1 : 0)
}
