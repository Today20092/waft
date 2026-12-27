// @vitest-environment node
import { describe, expect, it } from 'vitest'
import {
	branchVerdicts,
	latestPrs,
	planId,
	prunePlan,
	worktreeVerdict,
} from './plan.mjs'

const pr = (number, state, branch, oid) => ({
	number,
	state,
	headRefName: branch,
	headRefOid: oid,
})
const tree = (over) => ({
	path: 'C:/w/x',
	head: 'aaa',
	branch: 'feat/x',
	prunable: false,
	main: false,
	current: false,
	dirty: 0,
	nodeModules: true,
	...over,
})

describe('worktree pruning', () => {
	// Newest first, as gh returns them: the reopened PR wins over the old merged one.
	const prs = latestPrs([
		pr(9, 'OPEN', 'feat/open', 'ooo'),
		pr(8, 'MERGED', 'feat/x', 'aaa'),
		pr(7, 'MERGED', 'feat/open', 'old'),
		pr(6, 'CLOSED', 'feat/closed', 'ccc'),
	])
	const verdict = (over) => worktreeVerdict(tree(over), prs)

	it('removes a clean worktree whose branch merged at its current commit', () => {
		expect(verdict({})).toEqual({ kind: 'remove' })
	})

	it('keeps main, current, dirty, detached, open, closed, unknown and reused worktrees', () => {
		const reason = (over) => {
			const v = verdict(over)
			return v.kind === 'keep' ? v.reason : 'remove'
		}
		expect(reason({ main: true })).toBe('main worktree')
		expect(reason({ current: true })).toBe('current worktree')
		expect(reason({ dirty: 3 })).toBe('3 uncommitted files')
		expect(reason({ branch: null })).toBe('detached HEAD')
		expect(reason({ branch: 'feat/open', head: 'ooo' })).toBe('PR #9 is open')
		expect(reason({ branch: 'feat/closed', head: 'ccc' })).toBe(
			'PR #6 was closed without merging'
		)
		expect(reason({ branch: 'feat/none' })).toBe('no pull request')
		expect(reason({ head: 'bbb' })).toBe(
			'reused: new commits after PR #8 merged'
		)
	})

	it('keeps a locked worktree, and a recently used one when asked to', () => {
		expect(verdict({ locked: true, prunable: true }).reason).toBe('locked')
		const kind = (idleHours) =>
			worktreeVerdict(tree({ idleHours }), prs, 24).kind
		expect([kind(2), kind(30)]).toEqual(['keep', 'remove'])
	})

	it('forgets worktrees whose folder is gone', () => {
		expect(verdict({ prunable: true, dirty: null })).toEqual({ kind: 'remove' })
	})

	it('deletes only gone branches that merged and no worktree uses', () => {
		const result = branchVerdicts(
			[
				{ name: 'feat/x', tip: 'aaa', gone: true },
				{ name: 'feat/y', tip: 'yyy', gone: true },
				{ name: 'feat/live', tip: 'lll', gone: false },
				{ name: 'feat/used', tip: 'uuu', gone: true },
			],
			[{ path: 'C:/w/u', head: 'uuu', branch: 'feat/used', prunable: false }],
			prs
		)
		expect(result.map((r) => [r.branch.name, r.verdict.kind])).toEqual([
			['feat/x', 'remove'],
			['feat/y', 'keep'],
		])
	})
})

describe('the prune plan', () => {
	const prs = latestPrs([
		pr(8, 'MERGED', 'feat/x', 'aaa'),
		pr(7, 'MERGED', 'feat/gone', 'bbb'),
	])
	const gone = [
		{ name: 'feat/gone', tip: 'bbb', gone: true },
		{ name: 'feat/alone', tip: 'ccc', gone: true },
	]
	const facts = [
		tree({}),
		tree({ path: 'C:/w/lost', branch: 'feat/lost', dirty: null }),
		tree({ path: 'C:/w/busy', branch: 'feat/busy', dirty: 2 }),
	]

	it('lists every removal with its undo, and what it keeps', () => {
		expect(prunePlan(facts, gone, prs)).toEqual({
			actions: [
				{
					action: 'remove-worktree',
					path: 'C:/w/x',
					branch: 'feat/x',
					commit: 'aaa',
					undo: 'git worktree add -b feat/x "C:/w/x" aaa',
				},
				{ action: 'forget-worktree', path: 'C:/w/lost', undo: null },
				{
					action: 'delete-branch',
					branch: 'feat/gone',
					commit: 'bbb',
					undo: 'git branch feat/gone bbb',
				},
			],
			kept: [{ branch: 'feat/alone', reason: 'no pull request' }],
		})
	})

	it('has the same id until something in it changes', () => {
		const id = (branches) => planId(prunePlan(facts, branches, prs).actions)
		expect(id(gone)).toBe(id([...gone]))
		expect(id(gone)).not.toBe(id([]))
	})
})
