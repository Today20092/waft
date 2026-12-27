// @vitest-environment node
import { execFileSync } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { remove } from './remove.mjs'

// Under a git hook GIT_DIR points at this repo, and every git call below would write to it.
for (const key of Object.keys(process.env))
	if (key.startsWith('GIT_')) delete process.env[key]

let root
let action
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
const main = () => join(root, 'main')

beforeEach(() => {
	root = mkdtempSync(join(tmpdir(), 'waft-rm-'))
	git(root, 'init', '-q', '-b', 'main', main())
	git(main(), 'commit', '-qm', 'one', '--allow-empty')
	const path = join(root, 'x')
	git(main(), 'worktree', 'add', '-q', '-b', 'feat/x', path)
	action = {
		action: 'remove-worktree',
		path,
		branch: 'feat/x',
		commit: git(path, 'rev-parse', 'HEAD'),
	}
})
afterEach(() => rmSync(root, { recursive: true, force: true }))

it('removes the worktree and its branch', () => {
	remove(action, main())
	expect(existsSync(action.path)).toBe(false)
	expect(git(main(), 'branch', '--list', 'feat/x')).toBe('')
})

it('keeps a worktree that gained a commit or a file since the plan', () => {
	writeFileSync(join(action.path, 'new.txt'), 'work')
	expect(() => remove(action, main())).toThrow()
	git(action.path, 'add', '.')
	git(action.path, 'commit', '-qm', 'two')
	expect(() => remove(action, main())).toThrow('has moved since the plan')
	expect(existsSync(join(action.path, 'new.txt'))).toBe(true)
})
