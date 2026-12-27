// Carries out one removal of a prune plan (plan.mjs), unless its branch moved since the plan was made.
import { execFileSync } from 'node:child_process'
import { existsSync, readdirSync } from 'node:fs'

/** A removal that Windows cut short leaves only `.git`: no work in it, though git calls every file deleted. */
export const emptied = (path) =>
	readdirSync(path).every((name) => name === '.git')

/** Throws, and removes nothing, when another thread committed to the branch meanwhile. */
export function remove(action, checkout) {
	if (action.action === 'forget-worktree') return // `git worktree prune` does them together
	const git = (...args) =>
		execFileSync('git', args, {
			cwd: checkout,
			encoding: 'utf8',
			stdio: ['ignore', 'pipe', 'pipe'],
		}).trim()
	const { branch, commit, path } = action
	const unmoved = () => {
		if (git('rev-parse', `refs/heads/${branch}`) !== commit)
			throw new Error(`${branch} has moved since the plan`)
	}
	unmoved()
	if (action.action === 'remove-worktree') {
		const force = existsSync(path) && emptied(path) ? ['--force'] : []
		git('worktree', 'remove', ...force, path)
		unmoved()
	}
	git('branch', '-D', branch)
}
