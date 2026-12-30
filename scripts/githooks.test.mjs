// @vitest-environment node
// Runs the real .githooks in a temp repo, with pnpm and cargo replaced by scripts that log their arguments.
import { spawnSync } from 'node:child_process'
import {
	chmodSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { delimiter, dirname, join, resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.setConfig({ testTimeout: 60_000, hookTimeout: 60_000 })

let root
let repo
let env

function git(...args) {
	const { status, stderr } = spawnSync('git', args, {
		cwd: repo,
		env,
		encoding: 'utf8',
	})
	return { status, stderr }
}
function write(path, text) {
	mkdirSync(dirname(join(repo, path)), { recursive: true })
	writeFileSync(join(repo, path), text)
	git('add', path)
}
const commit = () => git('commit', '-qm', 'x')
function push(...paths) {
	for (const path of paths) write(path, `${path} // specta`)
	commit()
	writeFileSync(join(root, 'log'), '')
	const { status } = git('push', '-q', 'origin', 'HEAD')
	const ran = readFileSync(join(root, 'log'), 'utf8').trim().split('\n')
	return { status, ran }
}

beforeEach(() => {
	root = mkdtempSync(join(tmpdir(), 'waft-hooks-'))
	repo = join(root, 'repo')
	const bin = join(root, 'bin')
	mkdirSync(repo)
	mkdirSync(bin)
	const log = join(root, 'log').replaceAll('\\', '/')
	for (const name of ['pnpm', 'cargo']) {
		// `pnpm bindings` writes what DRIFT says the Rust types now generate.
		writeFileSync(
			join(bin, name),
			`#!/bin/sh\necho "${name} $*" >> "${log}"\nif [ "$*" = bindings ] && [ -n "$DRIFT" ]; then echo "$DRIFT" > src/core/bindings.ts; fi\n`
		)
		chmodSync(join(bin, name), 0o755)
	}
	// GIT_DIR, set when these tests themselves run under pre-push, would point git at the real repo.
	env = Object.fromEntries(
		Object.entries(process.env).filter(
			([key]) => !key.startsWith('GIT_') && key.toUpperCase() !== 'PATH'
		)
	)
	env.PATH = `${bin}${delimiter}${process.env.PATH}`
	git('init', '-q', '-b', 'main')
	git('config', 'user.name', 't')
	git('config', 'user.email', 't@t')
	write('src/core/bindings.ts', 'old\n')
	commit()
	spawnSync('git', ['init', '-q', '--bare', join(root, 'origin')], { env })
	git('remote', 'add', 'origin', join(root, 'origin'))
	git('push', '-q', 'origin', 'main')
	git('config', 'core.hooksPath', resolve('.githooks'))
	git('checkout', '-q', '-b', 'feat/x')
})
afterEach(() => rmSync(root, { recursive: true, force: true, maxRetries: 5 }))

describe('pre-commit', () => {
	it('allows a branch and refuses main', () => {
		write('a.txt', 'a')
		expect(commit().status).toBe(0)
		git('checkout', '-q', 'main')
		write('b.txt', 'b')
		expect(commit()).toMatchObject({
			status: 1,
			stderr: expect.stringContaining('shared checkout'),
		})
	})

	it('refuses brand files except on a brand branch', () => {
		write('docs/brand/logo.svg', 'x')
		write('src-tauri/icons/icon.png', 'x')
		expect(commit()).toMatchObject({
			status: 1,
			stderr: expect.stringContaining('docs/brand/logo.svg'),
		})
		git('checkout', '-q', '-b', 'brand/new-mark')
		expect(commit().status).toBe(0)
	})
})

describe('pre-push', () => {
	const DOCS = ['pnpm check:docs']
	const CODE = ['pnpm check:changed', 'cargo fmt --all --check']
	const SITE = [
		'pnpm -C site install --frozen-lockfile',
		'pnpm -C site check',
		'pnpm -C site build',
	]

	it('runs only the docs checks for docs', () => {
		expect(push('README.md', 'docs/a.html')).toEqual({ status: 0, ran: DOCS })
	})

	it('checks and builds the site for its Markdown', () => {
		expect(push('site/src/pages/privacy.md')).toEqual({
			status: 0,
			ran: [...CODE, ...SITE],
		})
	})

	it('refuses a push whose bindings are out of date', () => {
		env.DRIFT = 'new doc comment'
		expect(push('crates/waft-core/src/event.rs')).toEqual({
			status: 1,
			ran: [...CODE, 'pnpm bindings'],
		})
		// The hook left the regenerated file; committing it is the fix.
		expect(push('src/core/bindings.ts').status).toBe(1)
		git('add', 'src/core/bindings.ts')
		expect(push().status).toBe(0)
	})

	it('checks the bindings for a file with only commands', () => {
		write('src-tauri/src/crash.rs', '#[tauri::command]')
		expect(push()).toEqual({ status: 0, ran: [...CODE, 'pnpm bindings'] })
	})

	it('leaves the bindings alone when no bridge type changed', () => {
		write('crates/waft-core/src/net.rs', 'fn main() {}')
		expect(push('src/app.ts')).toEqual({ status: 0, ran: CODE })
	})
})
