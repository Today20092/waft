import { spawnSync } from 'node:child_process'
import { describe, expect, it } from 'vitest'

// Runs the real hook the way Claude Code does: tool input as JSON on stdin, exit 2 blocks.
function guard(command) {
	return spawnSync('node', ['.claude/hooks/git-guard.mjs'], {
		input: JSON.stringify({ tool_input: { command } }),
		encoding: 'utf8',
	}).status
}

describe('git guard hook', () => {
	it('blocks broad adds and pushes that skip the pre-push hook', () => {
		for (const command of [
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
		]) {
			expect(guard(command), command).toBe(2)
		}
	})

	it('lets explicit adds and normal pushes through', () => {
		for (const command of [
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
		]) {
			expect(guard(command), command).toBe(0)
		}
	})
})
