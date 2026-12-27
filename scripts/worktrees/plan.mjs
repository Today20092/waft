// Decides which local worktrees and branches `pnpm worktrees prune` may remove. Pure: main.ts gathers the facts.

import { createHash } from 'node:crypto'

/** The newest pull request for each branch. `prs` must be newest first, as `gh pr list` returns them. */
export function latestPrs(prs) {
	const byBranch = new Map()
	for (const pr of prs)
		if (!byBranch.has(pr.headRefName)) byBranch.set(pr.headRefName, pr)
	return byBranch
}

/** Why a branch's commits are or aren't safely merged. */
function merged(tip, pr) {
	if (!pr) return { kind: 'keep', reason: 'no pull request' }
	if (pr.state === 'OPEN')
		return { kind: 'keep', reason: `PR #${pr.number} is open` }
	if (pr.state === 'CLOSED')
		return {
			kind: 'keep',
			reason: `PR #${pr.number} was closed without merging`,
		}
	return tip === pr.headRefOid
		? { kind: 'remove' }
		: {
				kind: 'keep',
				reason: `reused: new commits after PR #${pr.number} merged`,
			}
}

/** `minIdleHours` keeps a worktree whose HEAD moved recently: its thread may still be working there. */
export function worktreeVerdict(w, prs, minIdleHours = 0) {
	if (w.main) return { kind: 'keep', reason: 'main worktree' }
	if (w.current) return { kind: 'keep', reason: 'current worktree' }
	if (w.locked) return { kind: 'keep', reason: 'locked' }
	if (w.prunable || w.dirty === null) return { kind: 'remove' }
	if (w.dirty > 0)
		return { kind: 'keep', reason: `${w.dirty} uncommitted files` }
	if (!w.branch) return { kind: 'keep', reason: 'detached HEAD' }
	const verdict = merged(w.head, prs.get(w.branch))
	if (verdict.kind === 'remove' && w.idleHours < minIdleHours)
		return { kind: 'keep', reason: `used in the last ${minIdleHours} hours` }
	return verdict
}

/** Gone branches no worktree uses. Branches with a live upstream are left alone. */
export function branchVerdicts(branches, worktrees, prs) {
	const used = new Set(worktrees.map((w) => w.branch))
	return branches
		.filter((b) => b.gone && !used.has(b.name))
		.map((branch) => ({
			branch,
			verdict: merged(branch.tip, prs.get(branch.name)),
		}))
}

/**
 * Everything a prune would do, in order, each with the command that undoes it, and the gone branches
 * it keeps. `facts` are the worktrees with what main.mjs saw in them.
 */
export function prunePlan(facts, branches, prs, minIdleHours = 0) {
	const actions = []
	for (const w of facts) {
		if (worktreeVerdict(w, prs, minIdleHours).kind !== 'remove') continue
		actions.push(
			w.dirty === null
				? { action: 'forget-worktree', path: w.path, undo: null }
				: {
						action: 'remove-worktree',
						path: w.path,
						branch: w.branch,
						commit: w.head,
						undo: `git worktree add -b ${w.branch} "${w.path}" ${w.head}`,
					}
		)
	}
	const kept = []
	for (const { branch, verdict } of branchVerdicts(branches, facts, prs)) {
		if (verdict.kind === 'remove')
			actions.push({
				action: 'delete-branch',
				branch: branch.name,
				commit: branch.tip,
				undo: `git branch ${branch.name} ${branch.tip}`,
			})
		else kept.push({ branch: branch.name, reason: verdict.reason })
	}
	return { actions, kept }
}

/** Names a plan by its content, so `--apply --plan <id>` does only what was reviewed. */
export const planId = (actions) =>
	createHash('sha256').update(JSON.stringify(actions)).digest('hex').slice(0, 8)
