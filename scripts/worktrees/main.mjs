// `pnpm worktrees [status|prune] [--apply]`: see AGENTS.md, "Agent threads".
import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { parseArgs } from 'node:util'
import * as z from 'zod'
import { branchVerdicts, latestPrs, worktreeVerdict } from './plan.mjs'

const USAGE = `Usage: pnpm worktrees [status|prune] [--apply]
  status            each worktree's branch, PR state, uncommitted files and node_modules
  prune             preview removing clean worktrees and gone branches whose PR merged
  prune --apply     remove them`

const run = (cmd, args, cwd) =>
	execFileSync(cmd, args, {
		encoding: 'utf8',
		stdio: ['ignore', 'pipe', 'pipe'],
		cwd,
	})
const lines = (text) => text.split('\n').filter((line) => line.trim() !== '')
// Git prints forward slashes on Windows; compare paths without case or slash differences.
const samePath = (a, b) =>
	a.replaceAll('\\', '/').toLowerCase() ===
	b.replaceAll('\\', '/').toLowerCase()

const { values, positionals } = parseArgs({
	allowPositionals: true,
	options: { apply: { type: 'boolean' } },
})
const command = positionals[0] ?? 'status'
if (command !== 'status' && command !== 'prune') {
	console.error(USAGE)
	process.exit(1)
}

function worktrees() {
	return run('git', ['worktree', 'list', '--porcelain'])
		.split(/\n\s*\n/)
		.flatMap((block) => {
			const fields = new Map(
				lines(block).map((line) => {
					const space = line.indexOf(' ')
					return space === -1
						? [line, '']
						: [line.slice(0, space), line.slice(space + 1)]
				})
			)
			const path = fields.get('worktree')
			if (path === undefined || fields.has('bare')) return []
			return [
				{
					path,
					head: fields.get('HEAD') ?? '',
					branch: fields.get('branch')?.replace(/^refs\/heads\//, '') ?? null,
					prunable: fields.has('prunable'),
				},
			]
		})
}

function branches() {
	return lines(
		run('git', [
			'for-each-ref',
			'--format=%(refname:short)%09%(objectname)%09%(upstream:track)',
			'refs/heads',
		])
	).map((line) => {
		const [name = '', tip = '', track = ''] = line.split('\t')
		return { name, tip, gone: track === '[gone]' }
	})
}

const PullRequests = z.array(
	z.object({
		number: z.number(),
		state: z.enum(['OPEN', 'CLOSED', 'MERGED']),
		headRefName: z.string(),
		headRefOid: z.string(),
	})
)

run('git', ['fetch', '--prune', '--quiet', 'origin'])
const prs = latestPrs(
	PullRequests.parse(
		JSON.parse(
			run('gh', [
				'pr',
				'list',
				'--state',
				'all',
				'--limit',
				'500',
				'--json',
				'number,state,headRefName,headRefOid',
			])
		)
	)
)
const current = run('git', ['rev-parse', '--show-toplevel']).trim()
const list = worktrees()
const facts = list.map((w, i) => {
	const present = !w.prunable && existsSync(w.path)
	return {
		...w,
		main: i === 0,
		current: samePath(w.path, current),
		dirty: present
			? lines(run('git', ['status', '--porcelain'], w.path)).length
			: null,
		nodeModules: present && existsSync(join(w.path, 'node_modules')),
	}
})

if (command === 'status') {
	for (const w of facts) {
		const pr = w.branch ? prs.get(w.branch) : undefined
		const verdict = worktreeVerdict(w, prs)
		console.log(
			[
				w.path,
				`  branch ${w.branch ?? '(detached)'} · PR ${pr ? `#${pr.number} ${pr.state.toLowerCase()}` : 'none'}` +
					` · ${w.dirty === null ? 'folder missing' : `${w.dirty} uncommitted`}` +
					` · node_modules ${w.nodeModules ? 'yes' : 'no'}`,
				`  ${verdict.kind === 'remove' ? 'can be pruned' : `keep: ${verdict.reason}`}`,
			].join('\n')
		)
	}
	const heavy = facts.filter((w) => w.nodeModules && /^c:/i.test(w.path)).length
	console.log(`\n${facts.length} worktrees, ${heavy} with node_modules on C:.`)
	process.exit(0)
}

const apply = values.apply === true
const say = (text) => console.log(`${apply ? '' : 'would '}${text}`)
let failures = 0
const attempt = (text, action) => {
	say(text)
	if (!apply) return
	try {
		action()
	} catch (error) {
		failures++
		console.error(
			`  failed: ${error instanceof Error ? error.message.trim() : String(error)}`
		)
	}
}

let stale = false
for (const w of facts) {
	if (worktreeVerdict(w, prs).kind !== 'remove') continue
	if (w.dirty === null) {
		say(`forget missing worktree ${w.path}`)
		stale = true
		continue
	}
	attempt(`remove worktree ${w.path} and branch ${w.branch ?? ''}`, () => {
		run('git', ['worktree', 'remove', w.path])
		if (w.branch) run('git', ['branch', '-D', w.branch])
	})
}
if (stale && apply) run('git', ['worktree', 'prune'])
for (const { branch, verdict } of branchVerdicts(branches(), list, prs)) {
	if (verdict.kind === 'remove')
		attempt(`delete gone branch ${branch.name}`, () =>
			run('git', ['branch', '-D', branch.name])
		)
	else console.log(`keep gone branch ${branch.name}: ${verdict.reason}`)
}
if (!apply)
	console.log(
		'\nDry run: nothing changed. Run `pnpm worktrees prune --apply` to do it.'
	)
process.exitCode = failures ? 1 : 0
