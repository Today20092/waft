// @vitest-environment node
// The command line itself: help and argument errors, none of which reach GitHub.
import { spawnSync } from 'node:child_process'
import { describe, expect, it } from 'vitest'
import { ghError } from './ticket/gh.mjs'

const node = (script, ...args) =>
	spawnSync(process.execPath, [script, ...args], { encoding: 'utf8' })
const ticket = (...args) => node('scripts/ticket/main.mjs', ...args)

describe('pnpm ticket', () => {
	it('answers --help', () => {
		const run = ticket('claim', '--help')
		expect(run.status).toBe(0)
		expect(run.stdout).toContain('Usage: pnpm ticket')
	})

	it('reports a mistake as one JSON object with a next step', () => {
		for (const [args, reason] of [
			[['pr', '7', '51', '--json'], 'invalid_url'],
			[['claim', '7', '--json'], 'usage'],
			[['nope', '--json'], 'usage'],
			[['next', '--limit', 'x', '--json'], 'usage'],
			[['next', '--loud', '--json'], 'usage'],
		]) {
			const run = ticket(...args)
			expect(run.status).toBe(1)
			expect(run.stdout).toBe('')
			const error = JSON.parse(run.stderr)
			expect(error.reason).toBe(reason)
			expect(error.next[0].run).toBeTruthy()
		}
	})

	it('says what gh said, not the whole query', () => {
		const error = ghError(['api', 'graphql', '-f', 'query=x'.repeat(500)], {
			stderr: 'gh: HTTP 401: Bad credentials\n',
		})
		expect(error.message).toBe(
			'gh api graphql failed: gh: HTTP 401: Bad credentials'
		)
		expect(error.next).toEqual([{ run: 'gh auth status', ready: true }])
	})
})

describe('pnpm worktrees', () => {
	it('suggests the command that was meant', () => {
		expect(ticket('hartbeat', '7').stderr).toContain('Did you mean heartbeat?')
		const run = node('scripts/worktrees/main.mjs', 'prun', '--json')
		expect(run.status).toBe(1)
		expect(JSON.parse(run.stderr).message).toContain('Did you mean prune?')
	})

	it('answers --help before it touches git', () => {
		const run = node('scripts/worktrees/main.mjs', '--help')
		expect(run.status).toBe(0)
		expect(run.stdout).toContain('Usage: pnpm worktrees')
	})
})

describe('pnpm bench', () => {
	const bench = (...args) => node('scripts/bench.mjs', ...args)

	it('answers --help and refuses a mistyped option without measuring', () => {
		expect(bench('--help').stdout).toContain('Usage: pnpm bench')
		const run = bench('web', '--comapre', 'main')
		expect(run.status).toBe(1)
		expect(run.stderr).toContain('Did you mean --compare?')
	})
})
