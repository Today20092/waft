// Decides which local worktrees and branches `pnpm worktrees prune` may remove. Pure: main.ts gathers the facts.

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
