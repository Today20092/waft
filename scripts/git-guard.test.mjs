import { spawn, spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'

// Under a git hook (pre-push), GIT_DIR and friends point at this repo; without this,
// git in the temp repos below would read and commit to it instead.
const env = Object.fromEntries(
	Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_'))
)

// Runs the real hook the way Claude Code does: tool input as JSON on stdin, exit 2 blocks.
function guard(command, cwd) {
	return new Promise((done, fail) => {
		const child = spawn('node', ['.claude/hooks/git-guard.mjs'], {
			env,
			stdio: ['pipe', 'ignore', 'ignore'],
		})
		child.on('error', fail)
		child.on('close', done)
		child.stdin.end(
			JSON.stringify({ tool_input: { command }, ...(cwd && { cwd }) })
		)
	})
}

// Starts every case at once, so a test takes as long as its slowest case, not their sum.
async function expectStatus(status, commands, cwd) {
	const results = await Promise.all(commands.map((c) => guard(c, cwd)))
	commands.forEach((command, i) => {
		expect(results[i], command).toBe(status)
	})
}

function git(...args) {
	const result = spawnSync(
		'git',
		['-c', 'user.name=t', '-c', 'user.email=t@t', ...args],
		{ encoding: 'utf8', env }
	)
	if (result.status !== 0) throw new Error(result.stderr)
}

// Each case starts node (and git), so a loaded machine needs more than the default 5 s per test.
describe('git guard hook', { timeout: 60_000 }, () => {
	it('blocks broad adds and pushes that skip the pre-push hook', () =>
		expectStatus(2, [
			'git add -A',
			'git add .',
			'git -C ../waft add --all',
			'git push --no-verify',
			'git push -u origin feat/x --no-verify',
			'cargo fmt && git push --no-verify origin HEAD',
			'git add -u',
			'git add --update src',
			'git add :/',
			'git add "."',
			'git push origin "--no-verify"',
			'git -C repo add -u',
			'git commit -a -m x',
			'git commit -am "x"',
			'git commit --all -m x',
			'git status && git commit -am x',
		]))

	it('lets explicit adds and normal pushes through', () =>
		expectStatus(0, [
			'git add src/app.tsx .cargo/config.toml',
			'git push -u origin feat/x',
			'git commit -m "skip --no-verify talk"',
			'git log --oneline',
			'git add ./src/a.ts',
			'git commit -m "x"',
			'git commit --amend --no-edit',
			'git commit -m x -S',
			'git commit -m "fix -a parsing"',
			"git commit -m 'use -am'",
			'git commit --message="fix -a parsing"',
			'git commit -m "say \\"-a\\" here; and -am"',
		]))

	it('blocks merges that delete the branch and so switch the checkout', async () => {
		await expectStatus(2, [
			'gh pr merge 12 --squash --delete-branch',
			'gh pr merge 12 -d --squash',
			'gh pr merge 12 -sd',
			'gh pr merge --auto --delete-branch',
		])
		await expectStatus(0, [
			'gh pr merge 12 --squash --auto',
			'gh pr merge 12 -s',
		])
	})

	describe('in the shared main checkout', () => {
		let root, main, linked
		beforeAll(() => {
			root = mkdtempSync(join(tmpdir(), 'git-guard-'))
			main = join(root, 'main')
			linked = join(root, 'linked')
			git('init', '-q', main)
			git('-C', main, 'commit', '-q', '--allow-empty', '-m', 'x')
			git('-C', main, 'worktree', 'add', '-q', '-b', 'side', linked)
		})
		afterAll(() => rmSync(root, { recursive: true, force: true }))

		it('blocks commands that move its files', async () => {
			await expectStatus(
				2,
				[
					'git checkout main',
					'git switch -c x',
					'git reset --hard origin/main',
					'git stash',
					'git stash push -m "wip"',
					'git pull',
					'git status && git checkout -- src/a.ts',
				],
				main
			)
			await expectStatus(2, [`git -C ${main} reset --hard`], linked)
		})

		it('allows them in a linked worktree, and reads in the main one', async () => {
			await expectStatus(
				0,
				['git checkout main', 'git reset --hard', 'git stash list', 'git pull'],
				linked
			)
			await expectStatus(
				0,
				[
					'git status',
					'git log --oneline',
					'git fetch',
					'git checkout-index -a',
					'git stash list',
				],
				main
			)
		})
	})
})
