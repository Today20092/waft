// Measures Waft's size, connection counts and speed (#268, #269).
//   pnpm bench [group...] [--accept "<reason>"] [--explain] [--compare <git ref>] [--markdown <file>] [--main <file>] [--accepted]
//   pnpm bench --raised <git ref>   exits 1 when a budget went up since <ref> (CI: it waits for a person)
// Groups: web, wasm, desktop, android, counts are held to bench/budgets.json (over budget
// exits 1); net, wan and start are timings, shown as a trend and never failing. With no group
// it runs every group whose build output exists, except the slow net, wan and start; a named
// group must have its output. --compare measures web, counts, net and wan at <ref> too, in a
// temporary worktree, and shows each change. Writes bench/results.json.
// --main <file> (a results.json measured on main; ignored when missing) fails growth since main
// instead of size, and --accepted lets that growth through when it fits the budget.
import { execFileSync, execSync, spawn } from 'node:child_process'
import {
	existsSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	statSync,
	writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { brotliCompressSync, constants } from 'node:zlib'

const BUDGETS = 'bench/budgets.json'
// A budget sits this far above its baseline: growth since the last --accept stays small, and a new
// budget starts below NEAR.
const HEADROOM = 0.1
// The groups that build what they measure, so --compare can run them at another commit.
const SELF_BUILDING = ['web', 'counts', 'net', 'wan']
const SLOW = ['net', 'wan', 'start']

/** Compares measured values with their budgets; pure, so bench.test.mjs can check it. */
export function compare(budgets, measured) {
	return Object.entries(measured).map(([metric, { value, unit, trend }]) => {
		const { baseline = null, budget = null } = budgets[metric] ?? {}
		const delta_pct = baseline ? pct(value, baseline) : null
		const status =
			budget === null
				? trend
					? 'trend'
					: 'new'
				: value > budget
					? 'over'
					: value < baseline
						? 'improved'
						: 'ok'
		return { metric, value, unit, baseline, delta_pct, budget, status }
	})
}

/** Makes each measured value the new baseline, with the budget HEADROOM above it (counts get none). */
export function accept(budgets, measured, reason) {
	const next = { ...budgets }
	for (const [metric, { value, unit, trend }] of Object.entries(measured))
		if (!trend)
			next[metric] = {
				unit,
				baseline: value,
				budget: unit === 'bytes' ? Math.ceil(value * (1 + HEADROOM)) : value,
				note: reason,
			}
	return Object.fromEntries(
		Object.entries(next).sort(([a], [b]) => a.localeCompare(b))
	)
}

/** Metrics whose baseline or budget went up between two budget files (new metrics don't count). */
export function raised(before, after) {
	return Object.keys(after).filter(
		(m) =>
			before[m] &&
			(after[m].budget > before[m].budget ||
				after[m].baseline > before[m].baseline)
	)
}

// What one PR may add without asking: 1% of main, or 2 KB for the small files. A count may not grow.
const FREE_GROWTH = 0.01
const FREE_BYTES = 2048
// main warns from here up, while there is still room to find the cause.
const NEAR = 0.95

/**
 * Which results fail. Without main's number, a metric fails over its budget. With it, only growth
 * can fail: a PR pays for what it adds, not for where main already is.
 */
export function failures(results, main, accepted) {
	return results.flatMap((r) => {
		const was = main[r.metric]
		if (r.budget === null) return []
		const over = r.value > r.budget
		if (was === undefined) return over ? [{ ...r, why: 'over' }] : []
		const free =
			r.unit === 'bytes' ? Math.max(was * FREE_GROWTH, FREE_BYTES) : 0
		if (r.value - was <= free) return []
		if (over) return [{ ...r, was, why: 'over' }]
		return accepted ? [] : [{ ...r, was, why: 'grew' }]
	})
}

/** Sizes at 95% of their budget or more. Counts sit at theirs by design. */
export const nearBudget = (results) =>
	results.filter(
		(r) => r.unit === 'bytes' && r.budget !== null && r.value >= r.budget * NEAR
	)

export const LABEL_POLICY =
	'Only the repository owner adds the budget-accepted label. An agent says in the PR what grew and why it is worth it, then waits, unless the owner told it to add the label to this PR.'

export const median = (samples) => {
	const s = [...samples].sort((a, b) => a - b)
	const mid = Math.floor(s.length / 2)
	return s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2
}

const pct = (value, base) => Math.round(((value - base) / base) * 1000) / 10
const brotli = (file) =>
	brotliCompressSync(readFileSync(file), {
		params: { [constants.BROTLI_PARAM_QUALITY]: 11 },
	}).length
const bytes = (value) => ({ value, unit: 'bytes' })
const files = (dir, test) =>
	existsSync(dir)
		? readdirSync(dir)
				.filter(test)
				.map((f) => join(dir, f))
		: []
const targetDirs = [
	...new Set(['target', process.env.CARGO_TARGET_DIR].filter(Boolean)),
]
const onWindows = process.platform === 'win32'

/** Runs one ignored bench test in crates/waft-core and returns the JSON it printed. */
function benchTest(name, profile = []) {
	const out = execFileSync(
		'cargo',
		[
			'test',
			'-q',
			...profile,
			'-p',
			'waft-core',
			'--lib',
			`tests_network::${name}`,
			'--',
			'--ignored',
			'--exact',
			'--nocapture',
		],
		{ encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }
	)
	const line = out.split('\n').find((l) => l.startsWith('BENCH '))
	if (!line) throw new Error(`${name} printed no BENCH line:\n${out}`)
	return JSON.parse(line.slice(6))
}

/** Runs a timing bench test in the perf profile: each metric's samples become a timing. */
const timings = (name) =>
	Object.fromEntries(
		Object.entries(benchTest(name, ['--profile', 'perf'])).map(
			([m, samples]) => [m, timing(m, samples)]
		)
	)

/** A timing from its samples: the median, so one slow run doesn't move it. */
const timing = (metric, samples) => ({
	value: median(samples),
	unit: metric.endsWith('.ms')
		? 'ms'
		: metric.endsWith('mib_per_s')
			? 'MiB/s'
			: 'bytes',
	trend: true,
	samples,
})

const groups = {
	web: {
		build: 'pnpm build',
		explain:
			'pnpm bench web --explain lists every chunk by its compressed size.',
		ready: () => existsSync('dist/index.html'),
		measure() {
			const assets = files('dist/assets', () => true)
			const html = readFileSync('dist/index.html', 'utf8')
			// The chunks index.html loads at start; everything else should load on demand.
			const entry = assets.filter(
				(f) => f.endsWith('.js') && html.includes(f.split(/[\\/]/).pop())
			)
			const sum = (list, size) => list.reduce((n, f) => n + size(f), 0)
			const js = assets.filter((f) => f.endsWith('.js'))
			const css = assets.filter((f) => f.endsWith('.css'))
			return {
				'web.entry.js': bytes(sum(entry, brotli)),
				'web.js': bytes(sum(js, brotli)),
				'web.css': bytes(sum(css, brotli)),
				'web.total': bytes(sum(assets, (f) => statSync(f).size)),
			}
		},
		details() {
			return files('dist/assets', () => true)
				.map((f) => [brotli(f), f])
				.sort(([a], [b]) => b - a)
				.map(([n, f]) => `${kb(n).padStart(10)} br  ${f}`)
				.join('\n')
		},
	},
	wasm: {
		build:
			'pnpm build:wasm (a release build: a --dev build is several times larger)',
		explain:
			'twiggy top -n 20 public/wasm/waft_web_bg.wasm (cargo install twiggy) shows what takes the space.',
		ready: () =>
			existsSync('public/wasm/waft_web_bg.wasm') &&
			existsSync('public/wasm/profile.txt') &&
			readFileSync('public/wasm/profile.txt', 'utf8') === 'release',
		measure: () => ({
			'wasm.raw': bytes(statSync('public/wasm/waft_web_bg.wasm').size),
			'wasm.br': bytes(brotli('public/wasm/waft_web_bg.wasm')),
		}),
	},
	desktop: {
		build: 'pnpm tauri build',
		explain:
			'cargo bloat --release -p waft --crates -n 20 (cargo install cargo-bloat) shows which crates take the space.',
		ready: () => Object.keys(desktopFiles()).length > 0,
		measure: () => ofFiles(desktopFiles()),
	},
	android: {
		build:
			'pnpm tauri android build --apk --target aarch64 (add --debug for the CI build)',
		explain:
			'unzip -lv <the apk> | sort -n | tail -20 shows the largest entries (usually lib/*/libwaft_lib.so).',
		ready: () => Object.keys(androidFiles()).length > 0,
		measure: () => ofFiles(androidFiles()),
	},
	counts: {
		build: 'cargo (it runs the bench_counts test in crates/waft-core)',
		explain:
			'cargo test -p waft-core --lib tests_network::bench_counts -- --ignored --exact --nocapture runs the scenario. A new connection costs at least one round trip, and so does each control message a step waits on: reuse the open connection, and fold a request into the one before it.',
		ready: () => true,
		measure() {
			return Object.fromEntries(
				Object.entries(benchTest('bench_counts')).map(([m, value]) => [
					m,
					{ value, unit: 'count' },
				])
			)
		},
	},
	net: {
		build:
			'cargo (it runs the bench_timings test in crates/waft-core with the perf profile)',
		ready: () => true,
		measure: () => timings('bench_timings'),
	},
	wan: {
		build:
			'cargo (it runs the bench_wan test in crates/waft-core with the perf profile)',
		ready: () => true,
		measure: () => timings('bench_wan'),
	},
	start: {
		build:
			'pnpm build:web for the web app; pnpm tauri build --no-bundle for the desktop app',
		ready: () => webReady() || desktopBinary() !== undefined,
		async measure() {
			const out = {}
			if (webReady()) out['start.web.ms'] = timing('.ms', await webStarts(5))
			// BENCH_START=web skips the desktop app (the nightly run's binary isn't built from main).
			const exe =
				process.env.BENCH_START === 'web' ? undefined : desktopBinary()
			if (exe)
				out['start.desktop.ms'] = timing('.ms', await desktopStarts(exe, 5))
			return out
		},
	},
}

const webReady = () =>
	existsSync('dist/index.html') && existsSync('dist/wasm/waft_web_bg.wasm')

/** Cold starts of the built web app, each in a fresh browser context: ms until the core works. */
async function webStarts(runs) {
	const { chromium } = await import('@playwright/test')
	const port = Number(process.env.E2E_PORT) || 4318
	// One command string: Windows runs pnpm through a shell.
	const server = spawn(`pnpm exec vite preview --port ${port} --strictPort`, {
		stdio: 'ignore',
		shell: true,
	})
	const browser = await chromium.launch()
	try {
		const url = `http://localhost:${port}/`
		for (let i = 0; i < 100; i++) {
			const up = await fetch(url).then(
				(r) => r.ok,
				() => false
			)
			if (up) break
			await new Promise((r) => setTimeout(r, 100))
		}
		const samples = []
		for (let i = 0; i < runs; i++) {
			const context = await browser.newContext()
			const page = await context.newPage()
			await page.goto(url)
			const ms = await page.waitForFunction(
				() => performance.getEntriesByName('waft:core-ready')[0]?.startTime,
				null,
				{ timeout: 30_000 }
			)
			samples.push(await ms.jsonValue())
			await context.close()
		}
		return samples
	} finally {
		await browser.close()
		if (onWindows)
			execFileSync('taskkill', ['/pid', String(server.pid), '/T', '/F'], {
				stdio: 'ignore',
			})
		else server.kill()
	}
}

function desktopBinary() {
	const name = onWindows ? 'waft.exe' : 'waft'
	const found = {}
	for (const dir of targetDirs) {
		const exe = join(dir, 'release', name)
		if (existsSync(exe)) keepNewest(found, 'exe', exe)
	}
	return found.exe
}

/** Cold starts of a release desktop build with its own empty state: ms until its page loads. */
async function desktopStarts(exe, runs) {
	const samples = []
	for (let i = 0; i < runs; i++) {
		const dir = mkdtempSync(join(tmpdir(), 'waft-start-'))
		const started = performance.now()
		const child = spawn(exe, [], {
			env: { ...process.env, WAFT_BENCH_START: '1', WAFT_DATA_DIR: dir },
			stdio: ['ignore', 'pipe', 'ignore'],
		})
		const ms = await new Promise((done, fail) => {
			const timer = setTimeout(() => {
				child.kill()
				fail(
					new Error(
						`${exe} never reported ready: it predates the start hook. Build this commit: pnpm tauri build --no-bundle`
					)
				)
			}, 60_000)
			child.stdout.on('data', (d) => {
				if (String(d).includes('BENCH ready')) {
					clearTimeout(timer)
					done(performance.now() - started)
				}
			})
		})
		await new Promise((r) => child.on('exit', r))
		// WebView2's helper processes hold the folder for a moment after the app quits.
		try {
			rmSync(dir, {
				recursive: true,
				force: true,
				maxRetries: 20,
				retryDelay: 250,
			})
		} catch {}
		samples.push(ms)
	}
	return samples
}

// Several builds can sit side by side (old versions, two flavours): keep the newest.
const keepNewest = (found, metric, file) => {
	if (
		!found[metric] ||
		statSync(file).mtimeMs > statSync(found[metric]).mtimeMs
	)
		found[metric] = file
}
const ofFiles = (found) =>
	Object.fromEntries(
		Object.entries(found).map(([m, file]) => [
			m,
			{ ...bytes(statSync(file).size), file },
		])
	)

function desktopFiles() {
	const found = {}
	for (const dir of targetDirs)
		for (const release of [
			join(dir, 'release'),
			join(dir, 'universal-apple-darwin', 'release'),
		]) {
			const bundle = join(release, 'bundle')
			for (const [metric, sub, ext] of [
				['desktop.dmg', 'dmg', '.dmg'],
				['desktop.appimage', 'appimage', '.AppImage'],
				['desktop.deb', 'deb', '.deb'],
				['desktop.exe', 'nsis', '-setup.exe'],
			])
				for (const f of files(join(bundle, sub), (n) => n.endsWith(ext)))
					keepNewest(found, metric, f)
		}
	return found
}

function androidFiles() {
	const apk = 'src-tauri/gen/android/app/build/outputs/apk'
	const found = {}
	for (const f of files(join(apk, 'universal', 'debug'), (n) =>
		n.endsWith('.apk')
	))
		keepNewest(found, 'android.debug.apk', f)
	for (const flavor of ['arm64', 'universal'])
		for (const f of files(join(apk, flavor, 'release'), (n) =>
			n.endsWith('.apk')
		))
			keepNewest(found, 'android.apk', f)
	return found
}

const kb = (n) => `${(n / 1024).toFixed(1)} KB`
const show = (value, unit) =>
	value === null || value === undefined
		? '-'
		: unit === 'bytes'
			? kb(value)
			: unit === 'ms'
				? `${value.toFixed(0)} ms`
				: unit === 'MiB/s'
					? `${value.toFixed(1)} MiB/s`
					: String(value)

/** Measures `names` at `ref` in a temporary worktree, with this script: { metric: value }. */
function measureAt(ref, names) {
	const dir = mkdtempSync(join(tmpdir(), 'waft-bench-'))
	const out = join(dir, '..', `${dir.split(/[\\/]/).pop()}.json`)
	const sh = (command) => execSync(command, { cwd: dir, stdio: 'inherit' })
	execFileSync('git', ['worktree', 'add', '--detach', dir, ref], {
		stdio: 'ignore',
	})
	try {
		if (names.includes('web')) {
			sh('pnpm install --frozen-lockfile --prefer-offline')
			sh('pnpm build')
		}
		execFileSync(
			process.execPath,
			[fileURLToPath(import.meta.url), ...names, '--json-out', out],
			{ cwd: dir, stdio: 'inherit' }
		)
		return JSON.parse(readFileSync(out, 'utf8'))
	} finally {
		execFileSync('git', ['worktree', 'remove', '--force', dir], {
			stdio: 'ignore',
		})
		rmSync(out, { force: true })
	}
}

const flag = (argv, name) => {
	const at = argv.indexOf(name)
	return at < 0 ? undefined : (argv[at + 1] ?? '')
}

async function main(argv) {
	const reason = flag(argv, '--accept')
	const ref = flag(argv, '--compare')
	const markdown = flag(argv, '--markdown')
	const jsonOut = flag(argv, '--json-out')
	const raisedSince = flag(argv, '--raised')
	const mainFile = flag(argv, '--main')
	for (const [name, value] of [
		['--accept', reason],
		['--compare', ref],
		['--markdown', markdown],
		['--json-out', jsonOut],
		['--raised', raisedSince],
		['--main', mainFile],
	])
		if (value !== undefined && (!value || value.startsWith('--'))) {
			console.error(
				`${name} needs a value, e.g. pnpm bench web --accept "three.js for the 3D faces" or --compare origin/main`
			)
			return 1
		}
	if (raisedSince) {
		let before = {}
		try {
			before = JSON.parse(
				execFileSync('git', ['show', `${raisedSince}:${BUDGETS}`], {
					encoding: 'utf8',
					stdio: ['ignore', 'pipe', 'ignore'],
				})
			)
		} catch {}
		const up = raised(before, JSON.parse(readFileSync(BUDGETS, 'utf8')))
		if (!up.length) return 0
		console.error(
			`These budgets went up since ${raisedSince}: ${up.join(', ')}.
` + `${LABEL_POLICY} Then re-run this check.`
		)
		return 1
	}
	const values = new Set([reason, ref, markdown, jsonOut, mainFile])
	const named = argv.filter((a) => !a.startsWith('--') && !values.has(a))
	const unknown = named.filter((g) => !groups[g])
	if (unknown.length) {
		console.error(
			`Unknown group ${unknown.join(', ')}. Groups: ${Object.keys(groups).join(', ')}.`
		)
		return 1
	}
	// --json-out is how --compare runs this script at another commit, which may have no budgets yet.
	if (!jsonOut && !existsSync(BUDGETS)) {
		console.error(
			`${BUDGETS} is missing. Restore it: git checkout -- ${BUDGETS}`
		)
		return 1
	}
	const budgets = jsonOut ? {} : JSON.parse(readFileSync(BUDGETS, 'utf8'))
	const run = named.length
		? named
		: Object.keys(groups).filter((g) => !SLOW.includes(g))
	let failed = false
	const measured = {}
	const explain = {}
	for (const g of run) {
		const group = groups[g]
		if (!group.ready()) {
			const message = `${g}: no build output. Build it first: ${group.build}`
			if (named.length && !jsonOut) {
				console.error(message)
				failed = true
			} else console.log(`skip  ${message}`)
			continue
		}
		try {
			for (const [metric, m] of Object.entries(await group.measure())) {
				measured[metric] = m
				explain[metric] = group.explain
			}
		} catch (e) {
			// The other commit may predate this group's test: it simply has no numbers.
			if (!jsonOut) throw e
			console.log(`skip  ${g}: ${e.message.split('\n')[0]}`)
		}
		if (argv.includes('--explain') && group.details)
			console.log(group.details())
	}
	if (jsonOut) {
		const numbers = Object.fromEntries(
			Object.entries(measured).map(([m, { value }]) => [m, value])
		)
		writeFileSync(jsonOut, JSON.stringify(numbers))
		return 0
	}

	if (reason && failed) {
		console.error('Nothing accepted: build the missing output first.')
		return 1
	}
	if (reason) {
		writeFileSync(
			BUDGETS,
			`${JSON.stringify(accept(budgets, measured, reason), null, '\t')}\n`
		)
		console.log(
			`Accepted the baselines into ${BUDGETS}. Commit it with the change.`
		)
	}
	const base = ref
		? measureAt(
				ref,
				run.filter((g) => SELF_BUILDING.includes(g))
			)
		: {}
	const results = compare(
		reason ? accept(budgets, measured, reason) : budgets,
		measured
	).map((r) => ({
		...r,
		...(ref && {
			base: base[r.metric] ?? null,
			vs_base_pct: base[r.metric] ? pct(r.value, base[r.metric]) : null,
		}),
		...(measured[r.metric].samples && { samples: measured[r.metric].samples }),
	}))
	writeFileSync(
		'bench/results.json',
		`${JSON.stringify(results, null, '\t')}\n`
	)

	for (const r of results) {
		const delta =
			r.delta_pct === null
				? ''
				: ` (${r.delta_pct >= 0 ? '+' : ''}${r.delta_pct}% on ${show(r.baseline, r.unit)})`
		const budget = r.budget === null ? '' : `, budget ${show(r.budget, r.unit)}`
		const vs = ref
			? `, ${ref}: ${show(r.base, r.unit)}${r.vs_base_pct === null ? '' : ` (${r.vs_base_pct >= 0 ? '+' : ''}${r.vs_base_pct}%)`}`
			: ''
		console.log(
			`${r.status.padEnd(8)} ${r.metric.padEnd(36)} ${show(r.value, r.unit).padStart(12)}${delta}${budget}${vs}`
		)
		// A shared CARGO_TARGET_DIR can hold another branch's old build: show which file was measured.
		const file = measured[r.metric].file
		if (file)
			console.log(
				`${''.padEnd(9)}${file}, built ${statSync(file).mtime.toISOString().slice(0, 16)}`
			)
	}
	if (markdown) writeFileSync(markdown, table(results, ref))
	const onMain =
		mainFile && existsSync(mainFile)
			? Object.fromEntries(
					JSON.parse(readFileSync(mainFile, 'utf8')).map((r) => [
						r.metric,
						r.value,
					])
				)
			: {}
	for (const r of failures(results, onMain, argv.includes('--accepted'))) {
		failed = true
		const grew =
			r.was === undefined ? '' : `, up ${show(r.value - r.was, r.unit)} on main`
		console.error(
			`\n${r.metric} is ${show(r.value, r.unit)}${grew}${r.why === 'over' ? `, over its budget of ${show(r.budget, r.unit)}` : ''}.\n` +
				`  Find the cause: ${explain[r.metric]}\n` +
				(r.why === 'over'
					? `  If the growth is worth it, raise the budget and say why: pnpm bench ${r.metric.split('.')[0]} --accept "<reason>"\n`
					: '  It fits the budget, so it needs only the budget-accepted label and a re-run of this job.\n') +
				`  ${LABEL_POLICY}`
		)
	}
	if (process.env.GITHUB_REF === 'refs/heads/main')
		for (const r of nearBudget(results))
			console.log(
				`::warning title=Near its size budget::${r.metric} is ${show(r.value, r.unit)}, ${Math.round((r.value / r.budget) * 100)}% of its budget of ${show(r.budget, r.unit)}. Shrink it, or have the owner accept a new baseline (docs/performance.md).`
			)
	const fresh = results.filter(
		(r) => r.status === 'new' || r.status === 'improved'
	)
	if (fresh.length && !reason)
		console.log(
			`\n${fresh.map((r) => r.metric).join(', ')}: new or smaller than the baseline. Lock it in: pnpm bench <group> --accept "<reason>"`
		)
	return failed ? 1 : 0
}

/** The results as a Markdown table, for the PR comment. */
function table(results, ref) {
	const head = ref
		? `| Metric | ${ref} | This change | Change | Budget |\n|---|---|---|---|---|`
		: '| Metric | Value | Budget |\n|---|---|---|'
	const rows = results.map((r) => {
		const budget =
			r.budget === null
				? 'trend'
				: `${show(r.budget, r.unit)}${r.status === 'over' ? ' **over**' : ''}`
		if (!ref) return `| ${r.metric} | ${show(r.value, r.unit)} | ${budget} |`
		const change =
			r.vs_base_pct === null
				? '-'
				: `${r.vs_base_pct >= 0 ? '+' : ''}${r.vs_base_pct}%`
		return `| ${r.metric} | ${show(r.base, r.unit)} | ${show(r.value, r.unit)} | ${change} | ${budget} |`
	})
	return `${head}\n${rows.join('\n')}\n`
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
	process.exitCode = await main(process.argv.slice(2))
