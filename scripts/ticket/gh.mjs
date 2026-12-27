// The GitHub adapter for `pnpm ticket`: every call goes through the gh CLI, and its JSON is parsed here.
// Reads go through one GraphQL request (plus one per list that passes 100 items): each gh call costs
// about 0.4 s, so the board used to take 20 s as 25 serial REST calls.
import { execFileSync } from 'node:child_process'
import * as z from 'zod'
import {
	CLAIMED_LABEL,
	PRIORITY_LABELS,
	READY_LABEL,
	TicketError,
} from './ticket.mjs'

/** A failed `gh` call, told by what gh printed: Node's own message repeats the whole GraphQL query. */
export function ghError(args, error) {
	const said =
		String(error.stderr ?? '').trim() ||
		(error.code === 'ENOENT' ? 'gh is not installed.' : String(error.code))
	const auth = /auth|HTTP 401/i.test(said)
	return new TicketError(
		`gh ${args.slice(0, 2).join(' ')} failed: ${said.split('\n').slice(0, 3).join(' ').slice(0, 300)}`,
		'github_failed',
		auth ? [{ run: 'gh auth status', ready: true }] : []
	)
}

// execFileSync passes arguments without a shell, so bodies need no quoting on Windows.
const gh = (...args) => {
	try {
		return execFileSync('gh', args, {
			encoding: 'utf8',
			stdio: ['ignore', 'pipe', 'pipe'],
			maxBuffer: 64 * 1024 * 1024, // the whole board comes back in one response
		})
	} catch (error) {
		throw ghError(args, error)
	}
}
const json = (schema, ...args) => schema.parse(JSON.parse(gh(...args)))

/** Runs `fields` inside this repository's GraphQL `repository { }` and returns that object. */
const repository = (fields) =>
	JSON.parse(
		gh(
			'api',
			'graphql',
			'-F',
			'owner={owner}',
			'-F',
			'repo={repo}',
			'-f',
			`query=query($owner: String!, $repo: String!) { repository(owner: $owner, name: $repo) { ${fields} } }`
		)
	).data.repository

const INFO = 'pageInfo { hasNextPage endCursor }'
const page = (after) =>
	`first: 100${after === undefined ? '' : `, after: ${JSON.stringify(after)}`}`
const connection = (name, args, nodes) => (after) =>
	`${name}(${page(after)}${args}) { ${INFO} nodes { ${nodes} } }`
const comments = connection(
	'comments',
	'',
	'fullDatabaseId body createdAt authorAssociation'
)
const files = connection('files', '', 'path')
const READY_FIELDS =
	'number title state assignees { totalCount } labels(first: 100) { nodes { name } } issueDependenciesSummary { blockedBy }'
const openIssues = (label, direction, nodes) =>
	connection(
		'issues',
		`, states: OPEN, labels: ${JSON.stringify([label])}, orderBy: { field: CREATED_AT, direction: ${direction} }`,
		nodes
	)

/** A connection's nodes across all its pages; `next(cursor)` fetches the page after `cursor`. */
function all(first, next) {
	const nodes = [...first.nodes]
	for (let info = first.pageInfo; info.hasNextPage; ) {
		const more = next(info.endCursor)
		nodes.push(...more.nodes)
		info = more.pageInfo
	}
	return nodes
}

// Anyone can comment on a public issue. Only people who can push may claim, or their text would
// reach every agent that reads the board, and one comment could block an issue.
const TRUSTED = ['OWNER', 'MEMBER', 'COLLABORATOR']
// Outside text goes to terminals and agents: no control, bidi or invisible characters.
const clean = (text) => text.replace(/[\p{Cc}\p{Cf}]/gu, ' ')

// REST `id` and GraphQL `fullDatabaseId` are the same number; `databaseId` is an Int that will overflow.
const Comment = z
	.object({
		fullDatabaseId: z.string(),
		body: z.string().nullable(),
		createdAt: z.string(),
	})
	.transform((c) => ({
		id: Number(c.fullDatabaseId),
		body: c.body ?? '',
		createdAt: c.createdAt,
	}))
const ReadyIssue = z
	.object({
		number: z.number(),
		title: z.string(),
		state: z.string(),
		assignees: z.object({ totalCount: z.number() }),
		labels: z.object({ nodes: z.array(z.object({ name: z.string() })) }),
		issueDependenciesSummary: z
			.object({ blockedBy: z.number() })
			.nullable()
			.optional(),
	})
	.transform((i) => ({
		number: i.number,
		title: clean(i.title),
		assignees: i.assignees.totalCount,
		openBlockers: i.issueDependenciesSummary?.blockedBy ?? 0,
	}))
const PullRequest = z.object({
	number: z.number(),
	url: z.string(),
	title: z.string().transform(clean),
	body: z.string(),
})

/**
 * Reads the board with `run` (a GraphQL `repository { }` runner): open pull requests, every claimed
 * issue's comment trail, `issue`'s trail, and with `frontier` the ready issues and priority lists,
 * or the sub-issues of `map`. Takes `run` so tests can feed it pages.
 */
export function readBoard(run, { issue, frontier = false, map } = {}) {
	const lists = {
		pullRequests: connection(
			'pullRequests',
			', states: OPEN, orderBy: { field: CREATED_AT, direction: DESC }',
			`number url title body ${files()}`
		),
		claimed: openIssues(CLAIMED_LABEL, 'DESC', `number ${comments()}`),
	}
	if (frontier && map === undefined) {
		lists.ready = openIssues(READY_LABEL, 'DESC', READY_FIELDS)
		// The REST order: oldest first, each issue after its sub-issues.
		for (const label of PRIORITY_LABELS)
			lists[label] = openIssues(
				label,
				'ASC',
				`number ${connection('subIssues', '', 'number')()}`
			)
	}
	// A single issue's connection, `name`, with `field(cursor)` giving the page after cursor.
	const one = (kind, number, name, field) => (after) =>
		run(`${kind}(number: ${number}) { ${field(after)} }`)[kind][name]
	const mapSubIssues = connection('subIssues', '', READY_FIELDS)
	const data = run(
		[
			...Object.entries(lists).map(([alias, field]) => `${alias}: ${field()}`),
			issue === undefined ? '' : `issue(number: ${issue}) { ${comments()} }`,
			frontier && map !== undefined
				? `map: issue(number: ${map}) { ${mapSubIssues()} }`
				: '',
		].join(' ')
	)
	const list = (alias) =>
		all(data[alias], (after) => run(`${alias}: ${lists[alias](after)}`)[alias])
	const trail = (number, first) =>
		all(first, one('issue', number, 'comments', comments))
			.filter((c) => TRUSTED.includes(c.authorAssociation))
			.map((c) => Comment.parse(c))

	const result = {
		pullRequests: list('pullRequests').map((pr) => ({
			...PullRequest.parse(pr),
			files: all(pr.files, one('pullRequest', pr.number, 'files', files)).map(
				(f) => z.string().parse(f.path)
			),
		})),
		claims: list('claimed').map((i) => ({
			number: z.number().parse(i.number),
			comments: trail(i.number, i.comments),
		})),
	}
	if (issue !== undefined) result.comments = trail(issue, data.issue.comments)
	if (frontier && map !== undefined)
		result.ready = all(
			data.map.subIssues,
			one('issue', map, 'subIssues', mapSubIssues)
		)
			.filter(
				(i) =>
					i.state === 'OPEN' &&
					i.labels.nodes.some((l) => l.name === READY_LABEL)
			)
			.map((i) => ReadyIssue.parse(i))
	else if (frontier) {
		result.ready = list('ready').map((i) => ReadyIssue.parse(i))
		result.prioritised = Object.fromEntries(
			PRIORITY_LABELS.map((label) => [
				label,
				list(label).flatMap((i) => [
					...all(
						i.subIssues,
						one(
							'issue',
							i.number,
							'subIssues',
							connection('subIssues', '', 'number')
						)
					).map((s) => z.number().parse(s.number)),
					z.number().parse(i.number),
				]),
			])
		)
	}
	return result
}

const RestComment = z
	.object({
		id: z.number(),
		body: z.string().nullable(),
		created_at: z.string(),
	})
	.transform((c) => ({ id: c.id, body: c.body ?? '', createdAt: c.created_at }))

const editClaimed = (issue, claimed) =>
	gh(
		'issue',
		'edit',
		String(issue),
		claimed ? '--add-label' : '--remove-label',
		CLAIMED_LABEL,
		claimed ? '--add-assignee' : '--remove-assignee',
		'@me'
	)

export const github = {
	read: (options) => readBoard(repository, options),
	addComment: (issue, body) =>
		json(
			RestComment,
			'api',
			`repos/{owner}/{repo}/issues/${issue}/comments`,
			'-f',
			`body=${body}`
		),
	deleteComment: (id) => {
		gh('api', '-X', 'DELETE', `repos/{owner}/{repo}/issues/comments/${id}`)
	},
	setClaimed: (issue, claimed) => {
		try {
			editClaimed(issue, claimed)
		} catch (error) {
			if (!claimed) throw error
			// The label is missing only in a fresh repository: make it, then try once more.
			gh(
				'label',
				'create',
				CLAIMED_LABEL,
				'--force',
				'--color',
				'5319E7',
				'--description',
				'Leased by a pnpm ticket claim'
			)
			editClaimed(issue, claimed)
		}
	},
}
