// `pnpm worktrees [status|prune|maintain] [--apply [--plan <id>]] [--json]`: see AGENTS.md, "Agent threads".
// Only Node built-ins: it runs nightly in the shared checkout, whose node_modules can be old.
import { execFileSync } from 'node:child_process'
import { appendFileSync, existsSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { parseArgs } from 'node:util'
import { closest } from '../closest.mjs'
import { fastForward } from './fast-forward.mjs'
import { latestPrs, planId, prunePlan, worktreeVerdict } from './plan.mjs'
import { emptied, remove } from './remove.mjs'

const USAGE = `Usage: pnpm worktrees [status|prune|maintain] [--apply [--plan <id>]] [--json]
  status            each worktree's branch, PR state, uncommitted files and node_modules
  prune             preview removing clean worktrees and gone branches whose PR merged
  prune --apply     remove them
  maintain          preview fast-forwarding the shared checkout's main, then pruning what sat idle for a day
  maintain --apply  do both; a nightly T3 Code workflow runs this
Each preview prints a plan id. --apply --plan <id> does that plan, or nothing if it has changed since.
Removals are logged with the command that undoes each one in waft-worktrees.jsonl, in the shared .git folder.
--json prints one JSON document on stdout; an error is one JSON object on stderr: reason, message, next.
Example: pnpm worktrees prune
Exit codes: 0 done, 1 error or a removal failed, 3 the plan changed.`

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

const COMMANDS = ['status', 'prune', 'maintain']
const jsonOut = process.argv.includes('--json')
const HELP = { run: 'pnpm worktrees --help', ready: true }

function fail(reason, message, next, code = 1) {
	const steps = next.map((n) => `\nNext: ${n.run}`).join('')
	console.error(
		jsonOut ? JSON.stringify({ reason, message, next }) : `${message}${steps}`
	)
	process.exit(code)
}

function readArgs() {
	try {
		return parseArgs({
			allowPositionals: true,
			options: {
				apply: { type: 'boolean' },
				plan: { type: 'string' },
				json: { type: 'boolean' },
				help: { type: 'boolean', short: 'h' },
			},
		})
	} catch (error) {
		return fail('usage', error.message, [HELP])
	}
}
const { values, positionals } = readArgs()
if (values.help || positionals[0] === 'help') {
	console.log(USAGE)
	process.exit(0)
}
const command = positionals[0] ?? 'status'
if (!COMMANDS.includes(command)) {
	const near = closest(command, COMMANDS)
	fail(
		'usage',
		`Unknown command: ${command}.${near ? ` Did you mean ${near}?` : ''}`,
		[HELP]
	)
}
if (values.plan !== undefined && !(values.apply && command !== 'status'))
	fail('usage', '--plan goes with prune --apply or maintain --apply.', [HELP])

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
					locked: fields.has('locked'),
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

const apply = values.apply === true
run('git', ['fetch', '--prune', '--quiet', 'origin'])
const list = worktrees()
// First, so the checkout moves even when GitHub's API is out of reach.
const forwarded =
	command === 'maintain' ? fastForward(list[0].path, apply) : null
if (forwarded && !jsonOut) console.log(forwarded)
function pullRequests() {
	try {
		return JSON.parse(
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
	} catch (error) {
		return fail(
			'github_failed',
			`gh pr list failed: ${String(error.stderr || error.message).trim()} Nothing was removed.`,
			[{ run: 'gh auth status', ready: true }]
		)
	}
}
const prs = latestPrs(pullRequests())
const current = run('git', ['rev-parse', '--show-toplevel']).trim()
/** Hours since HEAD last moved. `git status` rewrites the index, so its age says nothing. */
function idleHours(path) {
	const log = run('git', ['rev-parse', '--git-path', 'logs/HEAD'], path).trim()
	return (Date.now() - statSync(resolve(path, log)).mtimeMs) / 3_600_000
}
const facts = list.map((w, i) => {
	const present = !w.prunable && existsSync(w.path)
	const empty = present && i > 0 && emptied(w.path)
	return {
		...w,
		empty,
		idleHours: present ? idleHours(w.path) : 0,
		main: i === 0,
		current: samePath(w.path, current),
		dirty: present
			? empty
				? 0
				: lines(run('git', ['status', '--porcelain'], w.path)).length
			: null,
		nodeModules: present && existsSync(join(w.path, 'node_modules')),
	}
})

if (command === 'status') {
	const rows = facts.map((w) => {
		const pr = w.branch ? prs.get(w.branch) : undefined
		const verdict = worktreeVerdict(w, prs)
		return {
			path: w.path,
			branch: w.branch,
			pr: pr ? { number: pr.number, state: pr.state.toLowerCase() } : null,
			uncommitted: w.dirty,
			nodeModules: w.nodeModules,
			keep: verdict.kind === 'remove' ? null : verdict.reason,
		}
	})
	if (jsonOut) console.log(JSON.stringify({ worktrees: rows }, null, 2))
	else {
		for (const w of rows)
			console.log(
				[
					w.path,
					`  branch ${w.branch ?? '(detached)'} · PR ${w.pr ? `#${w.pr.number} ${w.pr.state}` : 'none'}` +
						` · ${w.uncommitted === null ? 'folder missing' : `${w.uncommitted} uncommitted`}` +
						` · node_modules ${w.nodeModules ? 'yes' : 'no'}`,
					`  ${w.keep === null ? 'can be pruned' : `keep: ${w.keep}`}`,
				].join('\n')
			)
		const heavy = rows.filter(
			(w) => w.nodeModules && /^c:/i.test(w.path)
		).length
		console.log(`\n${rows.length} worktrees, ${heavy} with node_modules on C:.`)
	}
	process.exit(0)
}

const { actions, kept } = prunePlan(
	facts,
	branches(),
	prs,
	command === 'maintain' ? 24 : 0
)
const plan = planId(actions)
if (values.plan !== undefined && values.plan !== plan)
	fail(
		'plan_changed',
		`Nothing was removed: plan ${values.plan} is out of date, it is now ${plan}. Review it again.`,
		[{ run: `pnpm worktrees ${command}`, ready: true }],
		3
	)

const phrase = (a) => {
	const was = a.commit ? ` (was ${a.commit.slice(0, 10)})` : ''
	switch (a.action) {
		case 'forget-worktree':
			return `forget missing worktree ${a.path}`
		case 'remove-worktree':
			return `remove worktree ${a.path} and branch ${a.branch}${was}`
		default:
			return `delete gone branch ${a.branch}${was}`
	}
}

const logFile = join(
	resolve(run('git', ['rev-parse', '--git-common-dir']).trim()),
	'waft-worktrees.jsonl'
)
const results = actions.map((a) => {
	if (!jsonOut) console.log(`${apply ? '' : 'would '}${phrase(a)}`)
	if (!apply) return { ...a, status: 'planned' }
	let result = { ...a, status: 'done' }
	// Written first, so a removal cut short still has its undo.
	appendFileSync(
		logFile,
		`${JSON.stringify({ at: new Date().toISOString(), plan, ...a })}\n`
	)
	try {
		remove(a, list[0].path)
	} catch (error) {
		const why = String(error.stderr || error.message).trim()
		result = { ...a, status: 'failed', error: why }
		if (!jsonOut) console.error(`  failed: ${why}`)
	}
	return result
})
if (apply && actions.some((a) => a.action === 'forget-worktree'))
	run('git', ['worktree', 'prune'])

const next = apply ? [] : [`pnpm worktrees ${command} --apply --plan ${plan}`]
if (jsonOut)
	console.log(
		JSON.stringify(
			{
				applied: apply,
				plan,
				...(forwarded && { fastForward: forwarded }),
				actions: results,
				kept,
				log: apply ? logFile : null,
				next: next.map((command) => ({ run: command, ready: true })),
			},
			null,
			2
		)
	)
else {
	for (const k of kept) console.log(`keep gone branch ${k.branch}: ${k.reason}`)
	if (!apply)
		console.log(`\nDry run: nothing changed. Run \`${next[0]}\` to do it.`)
	else if (actions.length > 0) console.log(`Logged with undo in ${logFile}`)
}
process.exitCode = results.some((r) => r.status === 'failed') ? 1 : 0
