// @vitest-environment node
import { expect, test } from 'vitest'
import { missingPaths } from './check-doc-paths.mjs'

const files = ['AGENTS.md', 'docs/ios.md', 'src/core/bindings.ts']
const missing = (text) => missingPaths(text, files).map((m) => m.path)

test('accepts files, folders, line numbers and paths inside commands', () => {
	expect(
		missing(
			'`docs/ios.md`, `src/core/`, `src/core/bindings.ts:12`, `docs/ios.md#build`, `cat docs/ios.md`, `ios.md`'
		)
	).toEqual([])
})

test('names a path that moved, with its line', () => {
	expect(missingPaths('ok\n\nRead `docs/gone.md`.', files)).toEqual([
		{ line: 3, path: 'docs/gone.md' },
	])
	expect(missing('`GONE.md`, `node src/core/old.mjs --x`')).toEqual([
		'GONE.md',
		'src/core/old.mjs',
	])
})

test('leaves placeholders, globs, other names and fenced blocks alone', () => {
	expect(
		missing(
			'`docs/<name>.md`, `src/**`, `docs/{a,b}.md`, `origin/main`, `waft/control/1`\n```\n`docs/gone.md`\n```'
		)
	).toEqual([])
})
