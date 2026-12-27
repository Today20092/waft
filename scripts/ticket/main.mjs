// `pnpm ticket <command>`: see AGENTS.md, "Agent threads".
import { execFileSync } from 'node:child_process'
import { basename, dirname, resolve } from 'node:path'
import { parseArgs } from 'node:util'
import { closest } from '../closest.mjs'
import { github } from './gh.mjs'
import {
	attachPr,
	board,
	capped,
	claim,
	heartbeat,
	LEASE_HOURS,
	reap,
	release,
	TicketError,
} from './ticket.mjs'

const USAGE = `Usage: pnpm ticket <command> [--json]
  next [--map <n>]                 ready, unclaimed tickets by priority, active claims and open PRs
  status                           active and expired claims, overlaps, ready tickets
  claim <n> --scope <paths...>     claim a ticket for ${LEASE_HOURS} hours
  heartbeat <n>                    renew your claim
  pr <n> <url>                     attach your pull request to your claim
  release <n> [--reason "..."]     release your claim
  reap                             release claims that expired with no open PR
next and status show at most 20 ready tickets and 20 pull requests; --limit <n> changes it, 0 shows all.
A claim is a comment on the issue. Undo claim with release, and release or reap with claim.
Example: pnpm ticket claim 12 --scope src/routes docs/android.md
Exit codes: 0 done, 1 error, 2 already claimed, 3 lost a claim race.
With --json, an error is one JSON object on stderr: reason, message, next.`

const COMMANDS = [
	'next',
	'status',
	'claim',
	'heartbeat',
	'pr',
	'release',
	'reap',
	'help',
]

const out = (text) => process.stdout.write(`${text}\n`)
const git = (...args) => execFileSync('git', args, { encoding: 'utf8' }).trim()

// Set by `run`, so a mistake in the arguments is reported like any other error.
let values = { json: process.argv.includes('--json') }
let command
let rest = []

function readArgs() {
	try {
		const parsed = parseArgs({
			allowPositionals: true,
			options: {
				scope: { type: 'string', multiple: true },
				map: { type: 'string' },
				limit: { type: 'string' },
				reason: { type: 'string' },
				json: { type: 'boolean' },
				help: { type: 'boolean', short: 'h' },
			},
		})
		values = parsed.values
		;[command, ...rest] = parsed.positionals
	} catch (error) {
		throw usageError(error.message)
	}
}

const usageError = (message) =>
	new TicketError(message, 'usage', [
		{ run: 'pnpm ticket --help', ready: true },
	])

function issueArg() {
	const n = Number(rest[0])
	if (!Number.isInteger(n) || n <= 0) throw usageError('Give an issue number.')
	return n
}

// Getters, so `next` and `status` skip the git calls that only claims need.
const deps = {
	github,
	// One worktree per thread, so its folder names the agent. Only the last two parts are posted.
	get agent() {
		const top = git('rev-parse', '--show-toplevel')
		const folder = `${basename(dirname(top))}/${basename(top)}`
		// Several threads share the main checkout, so there the thread's id tells them apart.
		const shared =
			resolve(git('rev-parse', '--git-dir')) ===
			resolve(git('rev-parse', '--git-common-dir'))
		const thread =
			process.env.T3CODE_THREAD_ID ?? process.env.CLAUDE_CODE_SESSION_ID
		return (
			process.env.TICKET_AGENT ??
			(shared && thread ? `${folder}@${thread.slice(0, 8)}` : folder)
		)
	},
	get branch() {
		return git('branch', '--show-current')
	},
	now: () => new Date(),
}

const leaseLine = (l) =>
	`#${l.issue}  ${l.agent}  ${l.branch}  until ${l.expiresAt}${l.pr ? `  ${l.pr}` : ''}\n    scope: ${l.scope.join(' ')}`
const overlapLine = (o) => `${o.a} and ${o.b}: ${o.paths.join(' ')}`
const section = (title, lines) =>
	out(
		`${title}\n${lines.length > 0 ? lines.map((l) => `  ${l}`).join('\n') : '  none'}`
	)

function printBoard(b, frontierFirst) {
	const frontier = () =>
		section(
			'Ready tickets',
			b.frontier.map(
				(i) => `${i.priority ? `${i.priority}  ` : ''}#${i.number}  ${i.title}`
			)
		)
	out(b.notice)
	if (frontierFirst) frontier()
	section('Active claims', b.live.map(leaseLine))
	section('Expired claims (pnpm ticket reap)', b.expired.map(leaseLine))
	section(
		'Open pull requests',
		b.pullRequests.map(
			(p) => `#${p.number}  ${p.title}\n    touches: ${p.modules.join(' ')}`
		)
	)
	section('Overlaps', b.overlaps.map(overlapLine))
	if (!frontierFirst) frontier()
	if (b.omitted)
		out(
			`Left out: ${b.omitted.frontier} ready tickets, ${b.omitted.pullRequests} pull requests. Show all: --limit 0`
		)
}

const nextLines = (next) => {
	for (const n of next) out(`${n.ready ? 'Next' : 'Next (fill in)'}: ${n.run}`)
}

function run() {
	readArgs()
	if (values.help) {
		out(USAGE)
		return 0
	}
	const emit = (result, text) =>
		values.json ? out(JSON.stringify(result, null, 2)) : text()
	switch (command) {
		case 'next':
		case 'status': {
			const map = values.map === undefined ? undefined : Number(values.map)
			if (map !== undefined && !Number.isInteger(map))
				throw usageError("--map takes the map issue's number.")
			const limit = Number(values.limit ?? 20)
			if (!Number.isInteger(limit) || limit < 0)
				throw usageError('--limit takes a number, or 0 for all.')
			const b = capped(board(deps, map), limit)
			emit(b, () => printBoard(b, command === 'next'))
			return 0
		}
		case 'claim': {
			const scope = [...(values.scope ?? []), ...rest.slice(1)]
			if (scope.length === 0)
				throw new TicketError(
					'Declare what you will touch: --scope <paths...>',
					'usage',
					[
						{
							run: `pnpm ticket claim ${issueArg()} --scope <paths...>`,
							ready: false,
						},
					]
				)
			const result = claim(deps, issueArg(), scope)
			switch (result.kind) {
				case 'claimed':
					emit(result, () => {
						out(
							`Claimed #${result.lease.issue} until ${result.lease.expiresAt}.`
						)
						for (const w of result.warnings)
							out(`Warning: overlaps ${overlapLine(w)}`)
					})
					return 0
				case 'refused':
					emit(result, () => {
						out(
							result.reason === 'open_pr'
								? `Refused: open pull request ${result.pr} already closes this issue.`
								: `Refused: ${leaseLine(result.lease)}`
						)
						nextLines(result.next)
					})
					return 2
				case 'race_lost':
					emit(result, () => {
						out(`Lost the race; claimed first by ${leaseLine(result.winner)}`)
						nextLines(result.next)
					})
					return 3
			}
			throw new TicketError(`Unknown claim result: ${result.kind}`)
		}
		case 'heartbeat': {
			const { issue, expiresAt } = heartbeat(deps, issueArg())
			emit({ ok: true, issue, expiresAt }, () =>
				out(`Renewed #${issue} until ${expiresAt}.`)
			)
			return 0
		}
		case 'pr': {
			const url = rest[1]
			const issue = issueArg()
			// A claim stays alive by its PR's exact URL, so anything else would let it expire.
			if (!/^https:\/\/github\.com\/[^/]+\/[^/]+\/pull\/\d+$/.test(url ?? '')) {
				const n = /^#?(\d+)$/.exec(url ?? '')?.[1]
				throw new TicketError(
					'Give the full pull request URL: pnpm ticket pr <n> https://github.com/<owner>/<repo>/pull/<number>',
					'invalid_url',
					[
						n
							? { run: `gh pr view ${n} --json url --jq .url`, ready: true }
							: { run: `pnpm ticket pr ${issue} <url>`, ready: false },
					]
				)
			}
			const { changed } = attachPr(deps, issue, url)
			emit({ ok: true, issue, pr: url, changed }, () =>
				out(changed ? 'Attached.' : 'Already attached.')
			)
			return 0
		}
		case 'release': {
			const issue = issueArg()
			const { changed } = release(deps, issue, values.reason ?? 'released')
			emit({ ok: true, issue, changed }, () =>
				out(
					changed ? 'Released.' : `#${issue} had no claim: nothing to release.`
				)
			)
			return 0
		}
		case 'reap': {
			const reaped = reap(deps)
			emit({ reaped }, () =>
				out(
					reaped.length > 0
						? `Reaped ${reaped.map((n) => `#${n}`).join(' ')}`
						: 'Nothing to reap.'
				)
			)
			return 0
		}
		case undefined:
		case 'help':
			out(USAGE)
			return 0
		default: {
			const near = closest(command, COMMANDS)
			throw usageError(
				`Unknown command: ${command}.${near ? ` Did you mean ${near}?` : ''}`
			)
		}
	}
}

try {
	process.exitCode = run()
} catch (error) {
	const message = error instanceof Error ? error.message : String(error)
	const reason = error instanceof TicketError ? error.reason : 'failed'
	const next = error instanceof TicketError ? error.next : []
	const lines = next.map(
		(n) => `\n${n.ready ? 'Next' : 'Next (fill in)'}: ${n.run}`
	)
	process.stderr.write(
		values.json
			? `${JSON.stringify({ reason, message, next })}\n`
			: `${message}${lines.join('')}\n`
	)
	process.exitCode = 1
}
