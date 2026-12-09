// The nightly benchmark on the owner's PC (#270): measures origin/main, keeps a history, and
// opens an issue when a timing has got 25% worse over the last 3 nights.
//   node scripts/bench-nightly.mjs [--force]
// It works in its own worktree (WAFT_NIGHTLY_DIR, default ~/.cache/waft-nightly) and skips the
// night while another cargo or rustc runs, unless --force: a busy PC gives wrong timings.
// History: ~/.cache/waft-bench/history.jsonl, one line a night. docs/performance.md explains it.
import { execFileSync, execSync } from 'node:child_process'
import {
	appendFileSync,
	existsSync,
	mkdirSync,
	readFileSync,
	rmSync,
} from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { median } from './bench.mjs'

const RECENT = 3 // nights that must agree before an issue opens
const WINDOW = 7 // nights before them that make the baseline
const THRESHOLD = 0.25

/** Timings at least THRESHOLD worse over the last RECENT nights than over the WINDOW before. */
export function regressions(history) {
	if (history.length < RECENT + 3) return []
	const recent = history.slice(-RECENT)
	const before = history.slice(-RECENT - WINDOW, -RECENT)
	const metrics = new Set(recent.flatMap((n) => Object.keys(n.timings)))
	const found = []
	for (const metric of metrics) {
		const values = (nights) =>
			nights.map((n) => n.timings[metric]).filter((v) => v !== undefined)
		const [now, then] = [values(recent), values(before)]
		if (now.length < RECENT || then.length < 3) continue
		const [a, b] = [median(now), median(then)]
		// Speed is better higher; time and memory are better lower.
		const worse = metric.endsWith('per_s') ? (b - a) / b : (a - b) / b
		if (worse >= THRESHOLD)
			found.push({
				metric,
				before: b,
				now: a,
				worse_pct: Math.round(worse * 100),
				good: before.at(-1).commit,
				bad: recent.at(-1).commit,
			})
	}
	return found
}

const busy = () => {
	const list =
		process.platform === 'win32'
			? execFileSync('tasklist', { encoding: 'utf8' })
			: execFileSync('ps', ['-A', '-o', 'comm'], { encoding: 'utf8' })
	return /^(cargo|rustc)(\.exe)?\b/im.test(list)
}

function main(argv) {
	if (!argv.includes('--force') && busy()) {
		console.log(
			'Skipped: cargo or rustc is running, and timings would be wrong.'
		)
		return 0
	}
	const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..')
	const dir =
		process.env.WAFT_NIGHTLY_DIR ?? join(homedir(), '.cache', 'waft-nightly')
	const history = join(homedir(), '.cache', 'waft-bench', 'history.jsonl')
	// WAFT_NIGHTLY_REF tries an unmerged branch; only main's nights go in the history.
	const ref = process.env.WAFT_NIGHTLY_REF ?? 'origin/main'
	// A scheduled task starts with a bare environment: use the shared build dir (AGENTS.md).
	process.env.CARGO_TARGET_DIR ??= join(homedir(), '.cache', 'waft-target')
	const bindgen = join(
		homedir(),
		'.cache',
		'waft-tools',
		'bin',
		'wasm-bindgen.exe'
	)
	if (!process.env.WASM_BINDGEN && existsSync(bindgen))
		process.env.WASM_BINDGEN = bindgen
	// The desktop binary in the shared dir is whatever was built last, not main.
	process.env.BENCH_START = 'web'
	const git = (...args) =>
		execFileSync('git', args, { cwd: dir, encoding: 'utf8' }).trim()
	const sh = (command) => execSync(command, { cwd: dir, stdio: 'inherit' })

	execFileSync('git', ['-C', repo, 'fetch', '-q', 'origin'])
	if (!existsSync(dir))
		execFileSync('git', ['-C', repo, 'worktree', 'add', '--detach', dir, ref])
	git('checkout', '-q', '--detach', ref)
	const commit = git('rev-parse', '--short', 'HEAD')
	const started = Date.now()
	sh('pnpm install --frozen-lockfile --prefer-offline')
	try {
		sh('pnpm build:web')
		// Over budget exits 1 but still writes the results: main's CI already reports that.
		try {
			sh('node scripts/bench.mjs web wasm counts net wan start')
		} catch {}
		const results = JSON.parse(
			readFileSync(join(dir, 'bench/results.json'), 'utf8')
		)
		const night = {
			date: new Date().toISOString().slice(0, 10),
			commit,
			minutes: Math.round((Date.now() - started) / 6000) / 10,
			timings: Object.fromEntries(
				results
					.filter((r) => r.status === 'trend')
					.map((r) => [r.metric, r.value])
			),
			budgets: Object.fromEntries(
				results
					.filter((r) => r.status !== 'trend')
					.map((r) => [r.metric, r.value])
			),
		}
		console.log(`Night ${night.date} at ${commit}: ${night.minutes} min.`)
		if (ref !== 'origin/main') return 0
		mkdirSync(dirname(history), { recursive: true })
		appendFileSync(history, `${JSON.stringify(night)}\n`)

		const nights = readFileSync(history, 'utf8')
			.trim()
			.split('\n')
			.map(JSON.parse)
		for (const r of regressions(nights)) report(r, git, dir)
	} finally {
		// Build output: the next night builds again.
		rmSync(join(dir, 'public/wasm'), { recursive: true, force: true })
		rmSync(join(dir, 'dist'), { recursive: true, force: true })
	}
	return 0
}

/** Opens one issue per regressed timing, unless one is already open for it. */
function report(r, git, dir) {
	const title = `Bench regression: ${r.metric} is ${r.worse_pct}% worse`
	const open = execFileSync(
		'gh',
		[
			'issue',
			'list',
			'--state',
			'open',
			'--search',
			`"Bench regression: ${r.metric}" in:title`,
			'--json',
			'number',
		],
		{ cwd: dir, encoding: 'utf8' }
	)
	if (JSON.parse(open).length) return
	const commits = git('log', '--oneline', `${r.good}..${r.bad}`) || '(none)'
	const body = [
		`The nightly benchmark on the owner's PC measured \`${r.metric}\` at ${r.now.toFixed(1)} (median of the last 3 nights), against ${r.before.toFixed(1)} over the nights before: ${r.worse_pct}% worse.`,
		'',
		`Last good night: ${r.good}. First of the bad nights' commits: ${r.bad}. Commits in between:`,
		'',
		'```',
		commits,
		'```',
		'',
		'Find the cause: check out a commit, run `pnpm bench net --compare <the commit before>` (docs/performance.md).',
	].join('\n')
	execFileSync('gh', ['issue', 'create', '--title', title, '--body', body], {
		cwd: dir,
		stdio: 'inherit',
	})
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
	process.exitCode = main(process.argv.slice(2))
