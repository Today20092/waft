// @vitest-environment node
// Guards for .github/workflows: actions pinned by commit, and `ci-ok` (the one
// required check) waiting for every CI job, so a new job can't skip the gate.
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from 'vitest'

const dir = '.github/workflows'
const read = (name) => readFileSync(join(dir, name), 'utf8')
const workflows = readdirSync(dir)
	.filter((n) => n.endsWith('.yml'))
	.concat('../actions/bench/action.yml')

test('every action is pinned to a commit SHA with its version in a comment', () => {
	const loose = []
	// Local reusable workflows (./.github/...) have no version to pin.
	for (const name of workflows)
		for (const [line, ref] of read(name).matchAll(
			/^\s*-?\s*uses:\s*([^.\s].*)$/gm
		))
			if (!/^[\w.-]+\/[\w./-]+@[0-9a-f]{40} # \S+$/.test(ref.trim()))
				loose.push(`${name}: ${line.trim()}`)
	expect(loose).toEqual([])
})

test('ci-ok needs every other CI job', () => {
	const ci = read('ci.yml')
	const jobs = [...ci.split(/^jobs:$/m)[1].matchAll(/^ {2}([\w-]+):$/gm)].map(
		(m) => m[1]
	)
	const needs = ci
		.split(/^ {2}ci-ok:$/m)[1]
		.match(/needs:\s*\[([^\]]*)\]/)[1]
		.split(',')
		.map((s) => s.trim())
		.filter(Boolean)
	expect(needs.sort()).toEqual(jobs.filter((j) => j !== 'ci-ok').sort())
})
