// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { readBoard } from './gh.mjs'
import {
	attachPr,
	board,
	capped,
	claim,
	heartbeat,
	reap,
	release,
	sharedPaths,
} from './ticket.mjs'

const HOUR = 60 * 60 * 1000

/** An in-memory GitHub. `beforePost` runs just before a comment lands, to slip in another thread's claim. */
function fakeGitHub(start) {
	let clock = start.getTime()
	let nextId = 1
	const comments = new Map()
	const claimed = new Set()
	const ready = []
	const priorities = {}
	const prs = []
	const hooks = {}
	const post = (issue, body) => {
		const comment = {
			id: nextId++,
			body,
			createdAt: new Date(clock).toISOString(),
		}
		comments.set(issue, [...(comments.get(issue) ?? []), comment])
		return comment
	}
	const github = {
		comments: (issue) => comments.get(issue) ?? [],
		addComment: (issue, body) => {
			const hook = hooks.beforePost
			delete hooks.beforePost
			hook?.(issue)
			return post(issue, body)
		},
		deleteComment: (id) => {
			for (const [issue, list] of comments)
				comments.set(
					issue,
					list.filter((c) => c.id !== id)
				)
		},
		setClaimed: (issue, on) => {
			if (on) claimed.add(issue)
			else claimed.delete(issue)
		},
		read: ({ issue } = {}) => ({
			pullRequests: [...prs],
			claims: [...claimed].map((number) => ({
				number,
				comments: comments.get(number) ?? [],
			})),
			comments: issue === undefined ? undefined : (comments.get(issue) ?? []),
			ready: ready.map((i) => ({
				...i,
				assignees: claimed.has(i.number) ? 1 : i.assignees,
			})),
			prioritised: { P0: [], P1: [], P2: [], ...priorities },
		}),
	}
	return {
		github,
		comments,
		claimed,
		ready,
		priorities,
		prs,
		hooks,
		advance: (ms) => {
			clock += ms
		},
		now: () => new Date(clock),
		deps: (agent) => ({
			github,
			agent,
			branch: `feat/${agent}`,
			now: () => new Date(clock),
		}),
	}
}

describe('pnpm ticket', () => {
	it('lets exactly one of two racing claims win, and the loser leaves no comment', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		// Thread B read the issue as free too, but its claim lands just before A's.
		gh.hooks.beforePost = () => {
			expect(claim(gh.deps('b'), 7, ['modules/grades']).kind).toBe('claimed')
		}
		const a = claim(gh.deps('a'), 7, ['modules/grades'])
		expect(a).toMatchObject({ kind: 'race_lost', winner: { agent: 'b' } })
		expect(gh.comments.get(7)).toHaveLength(1)
		expect(board(gh.deps('a')).live.map((l) => l.agent)).toEqual(['b'])
	})

	it('refuses a live claim and a ticket with an open PR', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		claim(gh.deps('a'), 7, ['docs'])
		expect(claim(gh.deps('b'), 7, ['docs'])).toMatchObject({
			kind: 'refused',
			reason: 'already_claimed',
		})
		gh.prs.push({
			number: 50,
			url: 'u50',
			title: '',
			body: 'Closes #8',
			files: [],
		})
		expect(claim(gh.deps('b'), 8, ['docs'])).toMatchObject({
			kind: 'refused',
			reason: 'open_pr',
		})
	})

	it('tells a rerun by the owner to renew, and restores the label', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		claim(gh.deps('a'), 7, ['docs'])
		gh.claimed.delete(7) // a crash between the comment and the label
		expect(claim(gh.deps('a'), 7, ['docs'])).toMatchObject({
			reason: 'already_claimed',
			next: [{ run: 'pnpm ticket heartbeat 7', ready: true }],
		})
		expect(gh.claimed.has(7)).toBe(true)
		expect(claim(gh.deps('b'), 7, ['docs']).next).toEqual([
			{ run: 'pnpm ticket next', ready: true },
		])
	})

	it('leaves the same state when release or pr runs twice', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		claim(gh.deps('a'), 7, ['docs'])
		expect(attachPr(gh.deps('a'), 7, 'u51')).toEqual({ changed: true })
		expect(attachPr(gh.deps('a'), 7, 'u51')).toEqual({ changed: false })
		expect(release(gh.deps('a'), 7, 'done')).toEqual({ changed: true })
		gh.claimed.add(7) // the first run was cut short before the label went
		expect(release(gh.deps('a'), 7, 'done')).toEqual({ changed: false })
		expect(gh.claimed.has(7)).toBe(false)
		expect(gh.comments.get(7)).toHaveLength(3)
	})

	it('tells threads in the shared checkout apart, and knows their older claims', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		claim(gh.deps('d/waft@one'), 7, ['docs'])
		expect(() => heartbeat(gh.deps('d/waft@two'), 7)).toThrow('is claimed by')
		claim(gh.deps('d/waft'), 8, ['docs'])
		expect(heartbeat(gh.deps('d/waft@two'), 8).issue).toBe(8)
	})

	it('caps the board, says what it left out, and keeps its shape', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		for (const number of [3, 2, 1])
			gh.ready.push({ number, title: '', assignees: 0, openBlockers: 0 })
		const b = board(gh.deps('a'))
		expect(capped(b, 2).frontier).toHaveLength(2)
		expect(capped(b, 2).omitted).toEqual({ frontier: 1, pullRequests: 0 })
		expect(capped(b, 0).frontier).toHaveLength(3)
		// What --json prints: add to it, don't rename or remove.
		expect(Object.keys(capped(b, 0)).sort()).toEqual([
			'expired',
			'frontier',
			'live',
			'notice',
			'omitted',
			'overlaps',
			'pullRequests',
		])
		claim(gh.deps('a'), 1, ['docs'])
		expect(Object.keys(board(gh.deps('a')).live[0]).sort()).toEqual([
			'agent',
			'branch',
			'claimId',
			'claimedAt',
			'commentId',
			'expiresAt',
			'issue',
			'pr',
			'scope',
		])
	})

	it('expires a lease after four hours unless renewed, and reaps it', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		claim(gh.deps('a'), 7, ['docs'])
		gh.advance(3 * HOUR)
		heartbeat(gh.deps('a'), 7)
		gh.advance(3 * HOUR)
		expect(reap(gh.deps('z'))).toEqual([])
		gh.advance(2 * HOUR)
		expect(board(gh.deps('z')).expired.map((l) => l.issue)).toEqual([7])
		expect(reap(gh.deps('z'))).toEqual([7])
		expect(gh.claimed.has(7)).toBe(false)
		expect(board(gh.deps('z')).expired).toEqual([])
		expect(claim(gh.deps('b'), 7, ['docs']).kind).toBe('claimed')
	})

	it('keeps a lease with an open PR alive past its expiry', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		claim(gh.deps('a'), 7, ['docs'])
		attachPr(gh.deps('a'), 7, 'u51')
		gh.prs.push({
			number: 51,
			url: 'u51',
			title: '',
			body: 'Closes #7',
			files: [],
		})
		gh.advance(10 * HOUR)
		expect(reap(gh.deps('z'))).toEqual([])
		expect(board(gh.deps('z')).live[0]?.pr).toBe('u51')
		gh.prs.length = 0 // the PR closed without merging
		expect(reap(gh.deps('z'))).toEqual([7])
	})

	it('only lets the owner release, and frees the ticket', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		gh.ready.push({ number: 7, title: 'Seven', assignees: 0, openBlockers: 0 })
		claim(gh.deps('a'), 7, ['docs'])
		expect(board(gh.deps('a')).frontier).toEqual([])
		expect(() => release(gh.deps('b'), 7, 'mine now')).toThrow(/claimed by a/)
		release(gh.deps('a'), 7, 'done')
		expect(board(gh.deps('a')).frontier.map((i) => i.number)).toEqual([7])
	})

	it('selects the frontier: unassigned, unblocked, unclaimed, no open PR', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		gh.ready.push(
			{ number: 1, title: 'free', assignees: 0, openBlockers: 0 },
			{ number: 2, title: 'blocked', assignees: 0, openBlockers: 1 },
			{ number: 3, title: 'assigned', assignees: 1, openBlockers: 0 },
			{ number: 4, title: 'has PR', assignees: 0, openBlockers: 0 },
			{ number: 5, title: 'claimed', assignees: 0, openBlockers: 0 }
		)
		gh.prs.push({
			number: 50,
			url: 'u50',
			title: '',
			body: 'fixes #4',
			files: [],
		})
		claim(gh.deps('a'), 5, ['docs'])
		expect(board(gh.deps('a')).frontier.map((i) => i.number)).toEqual([1])
	})

	it('puts the highest priority first, but keeps the order of a map', () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		for (const number of [5, 4, 3, 2, 1])
			gh.ready.push({ number, title: '', assignees: 0, openBlockers: 0 })
		// #2 is P1 itself and a sub-issue of a P0 parent.
		Object.assign(gh.priorities, { P0: [3, 2, 90], P1: [1, 2] })
		const listed = (map) =>
			board(gh.deps('a'), map).frontier.map((i) => [i.number, i.priority])
		expect(listed()).toEqual([
			[3, 'P0'],
			[2, 'P0'],
			[1, 'P1'],
			[5, null],
			[4, null],
		])
		expect(listed(90).map(([number]) => number)).toEqual([5, 4, 3, 2, 1])
	})

	it("warns when a claim's scope overlaps another claim or an open PR", () => {
		const gh = fakeGitHub(new Date('2026-12-10T10:00:00Z'))
		gh.prs.push({
			number: 50,
			url: 'u50',
			title: '',
			body: 'Closes #9',
			files: ['apps/server/drizzle/0012_x.sql', 'README.md'],
		})
		claim(gh.deps('a'), 7, ['modules/grades/'])
		const result = claim(gh.deps('b'), 8, [
			'modules\\grades\\src\\a.ts',
			'apps/server/drizzle',
		])
		expect(result).toMatchObject({
			kind: 'claimed',
			warnings: [
				{ b: 'claim #7', paths: ['modules/grades/src/a.ts'] },
				{ b: 'PR #50', paths: ['apps/server/drizzle/0012_x.sql'] },
			],
		})
		expect(board(gh.deps('a')).overlaps).toHaveLength(2)
	})

	it('matches paths by folder, not by prefix text', () => {
		expect(sharedPaths(['modules/grade'], ['modules/grades/a.ts'])).toEqual([])
		expect(sharedPaths(['.'], ['docs/a.md'])).toEqual(['docs/a.md'])
		expect(sharedPaths(['./.github/'], ['.github/workflows/ci.yml'])).toEqual([
			'.github/workflows/ci.yml',
		])
	})
})

describe('readBoard', () => {
	const pageOf = (nodes, endCursor) => ({
		pageInfo: { hasNextPage: endCursor !== undefined, endCursor },
		nodes,
	})
	const comment = (id) => ({
		fullDatabaseId: String(id),
		body: `c${id}`,
		createdAt: '2026-12-10T10:00:00Z',
		authorAssociation: 'OWNER',
	})
	const readyIssue = (number, more = {}) => ({
		number,
		title: `t${number}`,
		state: 'OPEN',
		assignees: { totalCount: 0 },
		labels: { nodes: [{ name: 'ready-for-agent' }] },
		issueDependenciesSummary: { blockedBy: 0 },
		...more,
	})

	/** Answers each query from `pages`, keyed by the start of the query; records every query. */
	function fakeRun(pages) {
		const queries = []
		const run = (query) => {
			queries.push(query)
			const key = Object.keys(pages).find((k) => query.startsWith(k))
			if (key === undefined) throw new Error(`unexpected query: ${query}`)
			return pages[key]
		}
		return { run, queries }
	}

	it('pages every list past 100 and maps nodes to the REST shapes', () => {
		const { run, queries } = fakeRun({
			'pullRequest(number: 5) { files(first: 100, after: "f1")': {
				pullRequest: { files: pageOf([{ path: 'b.ts' }]) },
			},
			'issue(number: 7) { comments(first: 100, after: "c1")': {
				issue: { comments: pageOf([comment(3_000_000_000)]) },
			},
			'issue(number: 20) { subIssues(first: 100, after: "s1")': {
				issue: { subIssues: pageOf([{ number: 22 }]) },
			},
			'ready: issues(first: 100, after: "r1"': {
				ready: pageOf([
					readyIssue(2, {
						assignees: { totalCount: 1 },
						issueDependenciesSummary: null,
					}),
				]),
			},
			'pullRequests: ': {
				pullRequests: pageOf([
					{
						number: 5,
						url: 'u5',
						title: 'five',
						body: 'Closes #7',
						files: pageOf([{ path: 'a.ts' }], 'f1'),
					},
				]),
				claimed: pageOf([
					{
						number: 7,
						comments: pageOf([{ ...comment(2), body: null }], 'c1'),
					},
				]),
				ready: pageOf(
					[readyIssue(1, { issueDependenciesSummary: { blockedBy: 2 } })],
					'r1'
				),
				P0: pageOf([{ number: 20, subIssues: pageOf([{ number: 21 }], 's1') }]),
				P1: pageOf([{ number: 30, subIssues: pageOf([]) }]),
				P2: pageOf([]),
			},
		})
		expect(readBoard(run, { frontier: true })).toEqual({
			pullRequests: [
				{
					number: 5,
					url: 'u5',
					title: 'five',
					body: 'Closes #7',
					files: ['a.ts', 'b.ts'],
				},
			],
			claims: [
				{
					number: 7,
					comments: [
						{ id: 2, body: '', createdAt: '2026-12-10T10:00:00Z' },
						{
							id: 3_000_000_000,
							body: 'c3000000000',
							createdAt: '2026-12-10T10:00:00Z',
						},
					],
				},
			],
			ready: [
				{ number: 1, title: 't1', assignees: 0, openBlockers: 2 },
				{ number: 2, title: 't2', assignees: 1, openBlockers: 0 },
			],
			prioritised: { P0: [21, 22, 20], P1: [30], P2: [] },
		})
		expect(queries).toHaveLength(5)
		expect(queries[0]).toContain(
			'orderBy: { field: CREATED_AT, direction: ASC }'
		)
	})

	it("reads one issue's trail, and a map's open ready sub-issues in order", () => {
		const { run, queries } = fakeRun({
			'issue(number: 90) { subIssues(first: 100, after: "m1")': {
				issue: { subIssues: pageOf([readyIssue(4)]) },
			},
			'pullRequests: ': {
				pullRequests: pageOf([]),
				claimed: pageOf([]),
				issue: {
					// A stranger's comment is no claim.
					comments: pageOf([
						{ ...comment(8), authorAssociation: 'NONE' },
						comment(9),
					]),
				},
				map: {
					subIssues: pageOf(
						[
							readyIssue(3),
							readyIssue(5, { state: 'CLOSED' }),
							readyIssue(6, { labels: { nodes: [] } }),
						],
						'm1'
					),
				},
			},
		})
		const read = readBoard(run, { issue: 8, frontier: true, map: 90 })
		expect(read.comments.map((c) => c.id)).toEqual([9])
		expect(read.ready.map((i) => i.number)).toEqual([3, 4])
		expect(read.prioritised).toBeUndefined()
		expect(queries[0]).toContain('issue(number: 8)')
	})
})
