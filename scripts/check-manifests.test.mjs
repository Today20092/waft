// @vitest-environment node
import { expect, test } from 'vitest'
import { tauriDependencies, unexplainedPatches } from './check-manifests.mjs'

test('accepts patches explained above the entry or the section header', () => {
	const ok = `[workspace]\n# why a\n[patch.crates-io]\na = { path = "vendor/a" }\n# why b\nb = { path = "vendor/b" }\n\n[profile.dev]\nc = 1`
	expect(unexplainedPatches(ok)).toEqual([])
})

test('rejects a patch entry with no comment above it', () => {
	const bad = `[patch.crates-io]\n# why a\na = { path = "vendor/a" }\nb = { path = "vendor/b" }`
	expect(unexplainedPatches(bad)).toEqual([4])
})

test('finds tauri dependencies', () => {
	expect(
		tauriDependencies('[dependencies]\nserde = "1"\ntauri-plugin-log = "2"')
	).toEqual([3])
	expect(tauriDependencies('[dependencies]\nserde = "1"')).toEqual([])
})
