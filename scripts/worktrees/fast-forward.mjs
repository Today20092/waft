// Brings the shared checkout's `main` up to origin/main, or says why it left it alone.
import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { resolve } from 'node:path'

/** Call after a fetch. Returns the line to print; throws only when git itself fails. */
export function fastForward(checkout, apply) {
	const git = (...args) =>
		execFileSync('git', args, {
			cwd: checkout,
			encoding: 'utf8',
			stdio: ['ignore', 'pipe', 'pipe'],
		}).trim()
	const skip = (reason) => `skip fast-forward of ${checkout}: ${reason}`

	const branch = git('branch', '--show-current')
	if (branch === '') return skip('detached HEAD')
	if (branch !== 'main') return skip(`on branch ${branch}`)
	for (const lock of ['index.lock', 'HEAD.lock'])
		if (existsSync(resolve(checkout, git('rev-parse', '--git-path', lock))))
			return skip(`${lock} exists, so git is busy there`)
	// Untracked files don't count: git refuses a merge that would overwrite one.
	const changed = git('status', '--porcelain', '--untracked-files=no')
	if (changed !== '')
		return skip(`${changed.split('\n').length} uncommitted files`)
	if (git('rev-list', '--count', 'origin/main..main') !== '0')
		return skip('main has commits origin/main does not')
	const behind = git('rev-list', '--count', 'main..origin/main')
	if (behind === '0') return `${checkout} is up to date`
	if (!apply) return `would fast-forward ${checkout} by ${behind} commits`
	try {
		git('merge', '--ff-only', '--quiet', 'origin/main')
	} catch (error) {
		return skip(error.stderr.trim())
	}
	return `fast-forwarded ${checkout} by ${behind} commits`
}
