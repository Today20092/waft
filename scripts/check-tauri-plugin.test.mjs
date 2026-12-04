// @vitest-environment node
import { expect, test } from 'vitest'
import { misplacedPlugins } from './check-tauri-plugin.mjs'

test('accepts the class right after the annotation, comments allowed', () => {
	const ok = `@TauriPlugin(\n  permissions = [Permission(strings = ["a"], alias = "b")]\n)\n// why\nclass WaftPlugin(a: Activity) : Plugin(a) {}`
	expect(misplacedPlugins(ok)).toEqual([])
})

test('rejects a declaration between the annotation and the class', () => {
	const bad = `\n@TauriPlugin(\n  permissions = []\n)\nprivate const val TAG = "waft"\nclass WaftPlugin : Plugin()`
	expect(misplacedPlugins(bad)).toEqual([2])
})
