// @vitest-environment node
import { execFileSync } from 'node:child_process'
import {
	existsSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { fastForward } from './fast-forward.mjs'

// Under a git hook GIT_DIR points at this repo, and every git call below would write to it.
for (const key of Object.keys(process.env))
	if (key.startsWith('GIT_')) delete process.env[key]

let root
let checkout
const git = (cwd, ...args) =>
	execFileSync(
		'git',
		[
			'-c',
			'user.name=t',
			'-c',
			'user.email=t@t',
			'-c',
			'core.hooksPath=',
			...args,
		],
		{ cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }
	).trim()

/** A checkout one commit behind its origin, which adds `new.txt` and edits `a.txt`. */
beforeEach(() => {
	root = mkdtempSync(join(tmpdir(), 'waft-ff-'))
	const origin = join(root, 'origin')
	checkout = join(root, 'checkout')
	git(root, 'init', '-q', '-b', 'main', origin)
	writeFileSync(join(origin, 'a.txt'), 'old')
	git(origin, 'add', '.')
	git(origin, 'commit', '-qm', 'one')
	git(root, 'clone', '-q', origin, checkout)
	writeFileSync(join(origin, 'a.txt'), 'newer')
	writeFileSync(join(origin, 'new.txt'), 'new')
	git(origin, 'add', '.')
	git(origin, 'commit', '-qm', 'two')
	git(checkout, 'fetch', '-q', 'origin')
})
afterEach(() => rmSync(root, { recursive: true, force: true, maxRetries: 5 }))

const moved = () => existsSync(join(checkout, 'new.txt'))

describe('fastForward', () => {
	it('moves a clean main to origin/main, once', () => {
		expect(fastForward(checkout, true)).toContain('by 1 commits')
		expect(moved()).toBe(true)
		expect(fastForward(checkout, true)).toContain('up to date')
	})

	it('changes nothing on a dry run', () => {
		expect(fastForward(checkout, false)).toContain('would fast-forward')
		expect(moved()).toBe(false)
	})

	it('skips a checkout with uncommitted work and leaves the work alone', () => {
		writeFileSync(join(checkout, 'a.txt'), 'mine')
		expect(fastForward(checkout, true)).toContain('1 uncommitted files')
		expect(moved()).toBe(false)
		expect(readFileSync(join(checkout, 'a.txt'), 'utf8')).toBe('mine')
	})

	it('moves past an untracked file, unless origin/main would overwrite it', () => {
		writeFileSync(join(checkout, 'new.txt'), 'mine')
		expect(fastForward(checkout, true)).toContain('skip')
		expect(readFileSync(join(checkout, 'new.txt'), 'utf8')).toBe('mine')
		rmSync(join(checkout, 'new.txt'))
		writeFileSync(join(checkout, 'notes.txt'), 'mine')
		expect(fastForward(checkout, true)).toContain('by 1 commits')
	})

	it('skips another branch, a detached HEAD, local commits and a git lock', () => {
		git(checkout, 'checkout', '-q', '-b', 'feat/x')
		expect(fastForward(checkout, true)).toContain('on branch feat/x')
		git(checkout, 'checkout', '-q', '--detach')
		expect(fastForward(checkout, true)).toContain('detached HEAD')
		git(checkout, 'checkout', '-q', 'main')
		const lock = join(checkout, '.git', 'index.lock')
		writeFileSync(lock, '')
		expect(fastForward(checkout, true)).toContain('index.lock exists')
		rmSync(lock)
		git(checkout, 'commit', '-qm', 'local', '--allow-empty')
		expect(fastForward(checkout, true)).toContain('main has commits')
		expect(moved()).toBe(false)
	})
})
