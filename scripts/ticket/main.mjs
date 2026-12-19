// `pnpm ticket <command>`: see AGENTS.md, "Agent threads".
import { execFileSync } from 'node:child_process'
import { basename, dirname } from 'node:path'
import { parseArgs } from 'node:util'
import { github } from './gh.mjs'
import {
	attachPr,
	board,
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
Exit codes: 0 done, 1 error, 2 already claimed, 3 lost a claim race.`

const out = (text) => process.stdout.write(`${text}\n`)
const git = (...args) => execFileSync('git', args, { encoding: 'utf8' }).trim()

const { values, positionals } = parseArgs({
	allowPositionals: true,
	options: {
		scope: { type: 'string', multiple: true },
		map: { type: 'string' },
		reason: { type: 'string' },
		json: { type: 'boolean' },
	},
})
const [command, ...rest] = positionals

function issueArg() {
	const n = Number(rest[0])
	if (!Number.isInteger(n) || n <= 0)
		throw new TicketError(`Give an issue number.\n${USAGE}`)
	return n
}

// Getters, so `next` and `status` skip the git calls that only claims need.
const deps = {
	github,
	// One worktree per thread, so its folder names the agent. Only the last two parts are posted.
	get agent() {
		const top = git('rev-parse', '--show-toplevel')
		return (
			process.env['TICKET_AGENT'] ??
			`${basename(dirname(top))}/${basename(top)}`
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
}

function run() {
	const emit = (result, text) =>
		values.json ? out(JSON.stringify(result, null, 2)) : text()
	switch (command) {
		case 'next':
		case 'status': {
			const map = values.map === undefined ? undefined : Number(values.map)
			if (map !== undefined && !Number.isInteger(map))
				throw new TicketError("--map takes the map issue's number.")
			const b = board(deps, map)
			emit(b, () => printBoard(b, command === 'next'))
			return 0
		}
		case 'claim': {
			const scope = [...(values.scope ?? []), ...rest.slice(1)]
			if (scope.length === 0)
				throw new TicketError('Declare what you will touch: --scope <paths...>')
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
					emit(result, () =>
						out(
							result.reason === 'open_pr'
								? `Refused: open pull request ${result.pr} already closes this issue.`
								: `Refused: ${leaseLine(result.lease)}`
						)
					)
					return 2
				case 'race_lost':
					emit(result, () =>
						out(`Lost the race; claimed first by ${leaseLine(result.winner)}`)
					)
					return 3
			}
			throw new TicketError(`Unknown claim result: ${result.kind}`)
		}
		case 'heartbeat':
			heartbeat(deps, issueArg())
			emit({ ok: true }, () => out(`Renewed for ${LEASE_HOURS} hours.`))
			return 0
		case 'pr': {
			const url = rest[1]
			if (url === undefined)
				throw new TicketError(
					'Give the pull request URL: pnpm ticket pr <n> <url>'
				)
			attachPr(deps, issueArg(), url)
			emit({ ok: true }, () => out('Attached.'))
			return 0
		}
		case 'release':
			release(deps, issueArg(), values.reason ?? 'released')
			emit({ ok: true }, () => out('Released.'))
			return 0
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
		default:
			out(USAGE)
			return 1
	}
}

try {
	process.exitCode = run()
} catch (error) {
	process.stderr.write(
		`${error instanceof Error ? error.message : String(error)}\n`
	)
	process.exitCode = 1
}
