// The GitHub adapter for `pnpm ticket`: every call goes through the gh CLI, and its JSON is parsed here.
import { execFileSync } from 'node:child_process'
import * as z from 'zod'
import { CLAIMED_LABEL } from './ticket.mjs'

// execFileSync passes arguments without a shell, so bodies need no quoting on Windows.
const gh = (...args) =>
	execFileSync('gh', args, {
		encoding: 'utf8',
		stdio: ['ignore', 'pipe', 'pipe'],
	})
const json = (schema, ...args) => schema.parse(JSON.parse(gh(...args)))
// `--paginate --jq '.[]'` prints one JSON value per line across all pages.
const lines = (schema, path) =>
	gh('api', '--paginate', path, '--jq', '.[] | tojson')
		.split('\n')
		.filter((line) => line.trim() !== '')
		.map((line) => schema.parse(JSON.parse(line)))

const RestComment = z
	.object({
		id: z.number(),
		body: z.string().nullable(),
		created_at: z.string(),
	})
	.transform((c) => ({ id: c.id, body: c.body ?? '', createdAt: c.created_at }))
const RestIssue = z.object({
	number: z.number(),
	title: z.string(),
	state: z.string(),
	assignees: z.array(z.unknown()),
	labels: z.array(z.object({ name: z.string() })),
	pull_request: z.unknown().optional(),
	issue_dependencies_summary: z.object({ blocked_by: z.number() }).optional(),
	sub_issues_summary: z.object({ total: z.number() }).optional(),
})

export const github = {
	comments: (issue) =>
		lines(
			RestComment,
			`repos/{owner}/{repo}/issues/${issue}/comments?per_page=100`
		),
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
		if (claimed) {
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
			gh(
				'issue',
				'edit',
				String(issue),
				'--add-label',
				CLAIMED_LABEL,
				'--add-assignee',
				'@me'
			)
		} else {
			gh(
				'issue',
				'edit',
				String(issue),
				'--remove-label',
				CLAIMED_LABEL,
				'--remove-assignee',
				'@me'
			)
		}
	},
	issues: (label, map) =>
		lines(
			RestIssue,
			map === undefined
				? `repos/{owner}/{repo}/issues?state=open&per_page=100&labels=${encodeURIComponent(label)}`
				: `repos/{owner}/{repo}/issues/${map}/sub_issues?per_page=100`
		)
			.filter(
				(i) =>
					i.pull_request === undefined &&
					i.state === 'open' &&
					i.labels.some((l) => l.name === label)
			)
			.map((i) => ({
				number: i.number,
				title: i.title,
				assignees: i.assignees.length,
				openBlockers: i.issue_dependencies_summary?.blocked_by ?? 0,
			})),
	// The open issues with this label, oldest first, each after its sub-issues in their order.
	prioritised: (label) =>
		lines(
			RestIssue,
			`repos/{owner}/{repo}/issues?state=open&per_page=100&sort=created&direction=asc&labels=${encodeURIComponent(label)}`
		).flatMap((i) => [
			...(i.sub_issues_summary?.total
				? lines(
						RestIssue,
						`repos/{owner}/{repo}/issues/${i.number}/sub_issues?per_page=100`
					).map((s) => s.number)
				: []),
			i.number,
		]),
	openPullRequests: () =>
		json(
			z.array(
				z.object({
					number: z.number(),
					url: z.string(),
					title: z.string(),
					body: z.string(),
					files: z.array(z.object({ path: z.string() })),
				})
			),
			'pr',
			'list',
			'--state',
			'open',
			'--limit',
			'100',
			'--json',
			'number,url,title,body,files'
		).map((pr) => ({ ...pr, files: pr.files.map((f) => f.path) })),
}
