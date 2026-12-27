// `pnpm worktrees [status|prune|maintain] [--apply]`: see AGENTS.md, "Agent threads".
// Only Node built-ins: it runs nightly in the shared checkout, whose node_modules can be old.
import { execFileSync } from 'node:child_process'
import { existsSync, readdirSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { parseArgs } from 'node:util'
import { fastForward } from './fast-forward.mjs'
import { branchVerdicts, latestPrs, worktreeVerdict } from './plan.mjs'

const USAGE = `Usage: pnpm worktrees [status|prune|maintain] [--apply]
  status            each worktree's branch, PR state, uncommitted files and node_modules
  prune             preview removing clean worktrees and gone branches whose PR merged
  prune --apply     remove them
  maintain          preview fast-forwarding the shared checkout's main, then pruning what sat idle for a day
  maintain --apply  do both; a nightly T3 Code workflow runs this
A removed branch is printed with its commit: \`git branch <name> <commit>\` brings it back.`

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

function readArgs() {
	try {
		return parseArgs({
			allowPositionals: true,
			options: {
				apply: { type: 'boolean' },
				help: { type: 'boolean', short: 'h' },
			},
		})
	} catch (error) {
		console.error(`${error.message}\n${USAGE}`)
		process.exit(1)
	}
}
const { values, positionals } = readArgs()
if (values.help || positionals[0] === 'help') {
	console.log(USAGE)
	process.exit(0)
}
const command = positionals[0] ?? 'status'
if (!['status', 'prune', 'maintain'].includes(command)) {
	console.error(`Unknown command: ${command}\n${USAGE}`)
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
if (command === 'maintain') console.log(fastForward(list[0].path, apply))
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
		console.error(
			`gh pr list failed: ${String(error.stderr ?? error.message).trim()}\nNothing was removed. Check the sign-in: gh auth status`
		)
		process.exit(1)
	}
}
const prs = latestPrs(pullRequests())
const current = run('git', ['rev-parse', '--show-toplevel']).trim()
/** A removal that Windows cut short leaves only `.git`: no work in it, though git calls every file deleted. */
const emptied = (path) => readdirSync(path).every((name) => name === '.git')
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

const minIdleHours = command === 'maintain' ? 24 : 0
let stale = false
for (const w of facts) {
	if (worktreeVerdict(w, prs, minIdleHours).kind !== 'remove') continue
	if (w.dirty === null) {
		say(`forget missing worktree ${w.path}`)
		stale = true
		continue
	}
	const was = w.branch ? ` (was ${w.head.slice(0, 10)})` : ''
	attempt(
		`remove worktree ${w.path} and branch ${w.branch ?? ''}${was}`,
		() => {
			run('git', [
				'worktree',
				'remove',
				...(w.empty ? ['--force'] : []),
				w.path,
			])
			if (w.branch) run('git', ['branch', '-D', w.branch])
		}
	)
}
if (stale && apply) run('git', ['worktree', 'prune'])
for (const { branch, verdict } of branchVerdicts(branches(), list, prs)) {
	if (verdict.kind === 'remove')
		attempt(
			`delete gone branch ${branch.name} (was ${branch.tip.slice(0, 10)})`,
			() => run('git', ['branch', '-D', branch.name])
		)
	else console.log(`keep gone branch ${branch.name}: ${verdict.reason}`)
}
if (!apply)
	console.log(
		`\nDry run: nothing changed. Run \`pnpm worktrees ${command} --apply\` to do it.`
	)
process.exitCode = failures ? 1 : 0
