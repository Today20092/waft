// Measures Waft's size, connection counts and speed (#268, #269).
//   pnpm bench [group...] [--accept "<reason>"] [--explain] [--compare <git ref>] [--markdown <file>]
//     [--same-code] [--report-only] [--json]
// Groups: web, wasm, desktop, android, holder are sizes, shown against bench/budgets.json and never
// failing; counts are held to it (over budget exits 1); net, wan and start are timings, shown as a
// trend and never failing, though one with a ceiling in bench/budgets.json says `over` past it.
// With no group
// it runs every group whose build output exists, except the slow net, wan, start and holder; a named
// group must have its output. --compare measures web, counts, net and wan at <ref> too, in a
// temporary worktree, and shows each change. For net and wan the two builds take turns, and a
// change counts only when their runs separate (`verdict`). They are skipped when the core is the
// same at <ref>, unless --same-code asks for them, to see the noise. Writes bench/results.json, which
// --json also prints, alone on stdout.
import { execFileSync, execSync, spawn } from 'node:child_process'
import {
	copyFileSync,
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
import { closest } from './closest.mjs'

const BUDGETS = 'bench/budgets.json'
// A budget sits this far above its baseline: growth since the last --accept stays small, and a new
// budget starts below NEAR.
const HEADROOM = 0.1
// The groups that build what they measure, so --compare can run them at another commit.
const SELF_BUILDING = ['web', 'counts', 'net', 'wan']
// The timings that --compare runs in turns, and the test each one runs.
const PAIRED = { net: 'bench_timings', wan: 'bench_wan' }
const ROUNDS = 9
// All that the timings' test binary is built from.
const CORE = [
	'crates/waft-core',
	'vendor',
	'Cargo.toml',
	'Cargo.lock',
	'.cargo',
	'rust-toolchain.toml',
]
const SLOW = ['net', 'wan', 'start', 'holder']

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

// main warns from here up, while there is still room to find the cause.
const NEAR = 0.95

/** Which results fail: only counts over their budget. Sizes and timings are reported, never failed. */
export const failures = (results) =>
	results.filter(
		(r) => r.unit === 'count' && r.budget !== null && r.value > r.budget
	)

/** Sizes at 95% of their budget or more. Counts sit at theirs by design. */
export const nearBudget = (results) =>
	results.filter(
		(r) => r.unit === 'bytes' && r.budget !== null && r.value >= r.budget * NEAR
	)

export const median = (samples) => {
	const s = [...samples].sort((a, b) => a - b)
	const mid = Math.floor(s.length / 2)
	return s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2
}

/**
 * What two sets of samples say: 'slower', 'faster' ('more', 'less' for memory) or 'none', no clear
 * change. A change needs 90% of all pairs (one sample from each side) to point the same way, a
 * rank-sum test: with 9 samples a side the same code does that about once in 350 metrics. It must
 * also be worth a look: 5%, and 2 ms. `null`: too few samples to say.
 */
export function verdict(base, samples, unit) {
	if (Math.min(base.length, samples.length) < 7) return null
	const [from, to] = [median(base), median(samples)]
	const change = Math.abs(to - from)
	if (change < from * 0.05 || (unit === 'ms' && change < 2)) return 'none'
	let higher = 0
	for (const b of base)
		for (const s of samples) higher += s > b ? 1 : s === b ? 0.5 : 0
	const share = higher / (base.length * samples.length)
	if (share > 0.1 && share < 0.9) return 'none'
	const up = share >= 0.9
	if (unit === 'bytes') return up ? 'more' : 'less'
	return up === (unit === 'ms') ? 'slower' : 'faster'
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

/** The JSON a bench test printed. */
function benchLine(name, out) {
	const line = out.split('\n').find((l) => l.startsWith('BENCH '))
	if (!line) throw new Error(`${name} printed no BENCH line:\n${out}`)
	return JSON.parse(line.slice(6))
}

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
			// By name alone: the base build may keep the test in another module.
			name,
			'--',
			'--ignored',
			'--nocapture',
		],
		{ encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }
	)
	return benchLine(name, out)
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
	holder: {
		build:
			'docker build -f crates/waft-holder/Dockerfile -t waft-holder . (with Docker running)',
		explain:
			'cargo bloat --release -p waft-holder --crates -n 20 (cargo install cargo-bloat) shows which crates take the space.',
		ready: () => {
			try {
				docker('image', 'inspect', HOLDER)
				return true
			} catch {
				return false
			}
		},
		measure: holderImage,
	},
	counts: {
		build: 'cargo (it runs the bench_counts test in crates/waft-core)',
		explain:
			'cargo test -p waft-core --lib bench_counts -- --ignored --nocapture runs the scenario. A new connection costs at least one round trip, so reuse the open connection.',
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

const HOLDER = 'waft-holder'
const docker = (...args) =>
	execFileSync('docker', args, {
		encoding: 'utf8',
		stdio: ['ignore', 'pipe', 'pipe'],
	}).trim()

/** The image's files, unpacked, and the resident memory of a holder with nothing to do. */
async function holderImage() {
	const arch = docker('image', 'inspect', '-f', '{{.Architecture}}', HOLDER)
	const id = docker('run', '-d', '--read-only', HOLDER)
	try {
		// The image's own size field differs between Docker's two image stores.
		const size = Number(
			execSync(`docker export ${id} | wc -c`, { encoding: 'utf8' })
		)
		await new Promise((r) => setTimeout(r, 20_000))
		const samples = []
		for (let i = 0; i < 5; i++) {
			const [, row] = docker('top', id, '-o', 'pid,rss').split('\n')
			samples.push(Number(row.trim().split(/\s+/)[1]) * 1024)
			await new Promise((r) => setTimeout(r, 1000))
		}
		return {
			[`holder.image.${arch}`]: bytes(size),
			[`holder.idle.${arch}`]: bytes(median(samples)),
		}
	} finally {
		docker('rm', '-fv', id)
	}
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

/** Whether the timings' test binary is built from the same files here and at `ref`. */
function sameCore(ref) {
	try {
		execFileSync('git', ['diff', '--quiet', ref, '--', ...CORE])
		return true
	} catch (e) {
		if (e.status === 1) return false
		throw e
	}
}

/** Builds the timings' test binary in `cwd` and copies it to `to`: a shared target dir may reuse its name. */
function buildTimings(cwd, to) {
	const out = execFileSync(
		'cargo',
		[
			'test',
			'--no-run',
			'--profile',
			'perf',
			'-p',
			'waft-core',
			'--lib',
			'--message-format=json',
		],
		{
			cwd,
			encoding: 'utf8',
			maxBuffer: 1 << 28,
			stdio: ['ignore', 'pipe', 'inherit'],
		}
	)
	const built = out
		.split('\n')
		.filter((l) => l.startsWith('{'))
		.map((l) => JSON.parse(l))
		.find((m) => m.executable && m.target?.name === 'waft_core')
	if (!built) throw new Error(`cargo built no waft-core test binary in ${cwd}`)
	copyFileSync(built.executable, to)
	return { exe: to, cwd: join(cwd, 'crates', 'waft-core') }
}

/**
 * Times `names` here and in `dir`, the worktree of the other commit, in turns, so a slow minute on
 * this machine hits both: { metric: { base: samples, samples } }.
 */
function measureInTurns(dir, names) {
	const suffix = onWindows ? '.exe' : ''
	const here = buildTimings(process.cwd(), join(dir, `bench-here${suffix}`))
	const there = buildTimings(dir, join(dir, `bench-there${suffix}`))
	const rounds = Number(process.env.BENCH_RUNS) || ROUNDS
	const found = {}
	for (const name of names)
		for (let round = 0; round < rounds; round++) {
			console.error(`${name}: round ${round + 1} of ${rounds}`)
			const turn = [
				['samples', here],
				['base', there],
			]
			for (const [side, { exe, cwd }] of round % 2 ? turn.reverse() : turn) {
				const out = execFileSync(
					exe,
					[PAIRED[name], '--ignored', '--nocapture', '--quiet'],
					{
						cwd,
						encoding: 'utf8',
						env: { ...process.env, BENCH_RUNS: '1' },
						stdio: ['ignore', 'pipe', 'inherit'],
					}
				)
				for (const [m, samples] of Object.entries(
					benchLine(PAIRED[name], out)
				)) {
					found[m] ??= { base: [], samples: [] }
					found[m][side].push(...samples)
				}
			}
		}
	return found
}

/**
 * Measures `names` at `ref` in a temporary worktree: web and counts with this script, as
 * { values: { metric: value } }, and `paired` groups in turns with this commit, as { turns }.
 */
function measureAt(ref, names, paired) {
	const dir = mkdtempSync(join(tmpdir(), 'waft-bench-'))
	const out = join(dir, '..', `${dir.split(/[\\/]/).pop()}.json`)
	const sh = (command) =>
		execSync(command, { cwd: dir, stdio: ['ignore', 2, 2] })
	execFileSync('git', ['worktree', 'add', '--detach', dir, ref], {
		stdio: 'ignore',
	})
	try {
		if (names.includes('web')) {
			sh('pnpm install --frozen-lockfile --prefer-offline')
			sh('pnpm build')
		}
		if (names.length)
			execFileSync(
				process.execPath,
				[fileURLToPath(import.meta.url), ...names, '--json-out', out],
				{ cwd: dir, stdio: ['ignore', 2, 2] }
			)
		return {
			values: names.length ? JSON.parse(readFileSync(out, 'utf8')) : {},
			turns: paired.length ? measureInTurns(dir, paired) : {},
		}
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

const USAGE = `Usage: pnpm bench [group...] [options]
Groups: ${Object.keys(groups).join(', ')}. With none: every built group except ${SLOW.join(', ')}.
  --compare <git ref>   measure that commit too, and show each change
  --accept "<reason>"   make the measured values the new baselines in ${BUDGETS} (undo: git checkout -- ${BUDGETS})
  --explain             show what a size is made of
  --same-code           time net and wan even when the core did not change
  --markdown <file>     write the table for a pull request
  --report-only         report counts over budget without failing the command
  --json                print the results as one JSON document on stdout; the rest goes to stderr
Example: pnpm bench net --compare origin/main
Exit codes: 0 done, 1 a count over budget, a missing build or a wrong command.
What each metric means: docs/performance.md`
const FLAGS = [
	'--accept',
	'--compare',
	'--explain',
	'--help',
	'--json',
	'--json-out',
	'--markdown',
	'--report-only',
	'--same-code',
]

export async function main(argv) {
	if (argv.includes('--help') || argv.includes('-h')) {
		console.log(USAGE)
		return 0
	}
	const json = argv.includes('--json')
	const say = json ? console.error : console.log
	const reason = flag(argv, '--accept')
	const ref = flag(argv, '--compare')
	const markdown = flag(argv, '--markdown')
	const jsonOut = flag(argv, '--json-out')
	for (const [name, value] of [
		['--accept', reason],
		['--compare', ref],
		['--markdown', markdown],
		['--json-out', jsonOut],
	])
		if (value !== undefined && (!value || value.startsWith('--'))) {
			console.error(
				`${name} needs a value, e.g. pnpm bench web --accept "three.js for the 3D faces" or --compare origin/main`
			)
			return 1
		}
	const values = new Set([reason, ref, markdown, jsonOut])
	const named = argv.filter((a) => !a.startsWith('--') && !values.has(a))
	const wrong = argv.find(
		(a) => a.startsWith('--') && !values.has(a) && !FLAGS.includes(a)
	)
	if (wrong) {
		const near = closest(wrong, FLAGS)
		console.error(
			`Unknown option ${wrong}.${near ? ` Did you mean ${near}?` : ''} See: pnpm bench --help`
		)
		return 1
	}
	const unknown = named.filter((g) => !groups[g])
	if (unknown.length) {
		const near = closest(unknown[0], Object.keys(groups))
		console.error(
			`Unknown group ${unknown.join(', ')}.${near ? ` Did you mean ${near}?` : ''} Groups: ${Object.keys(groups).join(', ')}.`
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
	const timed = ref ? run.filter((g) => PAIRED[g]) : []
	const sameCode =
		timed.length > 0 && !argv.includes('--same-code') && sameCore(ref)
	if (sameCode)
		say(
			`skip  ${timed.join(', ')}: the core is the same as at ${ref}, so a timing could only show noise. --same-code times it anyway.`
		)
	let failed = false
	const measured = {}
	const explain = {}
	for (const g of run) {
		if (timed.includes(g)) continue
		const group = groups[g]
		if (!group.ready()) {
			const message = `${g}: no build output. Build it first: ${group.build}`
			if (named.length && !jsonOut) {
				console.error(message)
				failed = true
			} else say(`skip  ${message}`)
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
			say(`skip  ${g}: ${e.message.split('\n')[0]}`)
		}
		if (argv.includes('--explain') && group.details) say(group.details())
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
		say(`Accepted the baselines into ${BUDGETS}. Commit it with the change.`)
	}
	const base = ref
		? measureAt(
				ref,
				run.filter((g) => SELF_BUILDING.includes(g) && !PAIRED[g]),
				sameCode ? [] : timed
			)
		: { values: {}, turns: {} }
	for (const [metric, { base: before, samples }] of Object.entries(
		base.turns
	)) {
		if (!samples.length) continue
		measured[metric] = timing(metric, samples)
		if (before.length) base.values[metric] = median(before)
	}
	const results = compare(
		reason ? accept(budgets, measured, reason) : budgets,
		measured
	).map((r) => ({
		...r,
		...(ref && {
			base: base.values[r.metric] ?? null,
			vs_base_pct: base.values[r.metric]
				? pct(r.value, base.values[r.metric])
				: null,
		}),
		...(base.turns[r.metric] && {
			base_samples: base.turns[r.metric].base,
			verdict: verdict(
				base.turns[r.metric].base,
				base.turns[r.metric].samples,
				r.unit
			),
		}),
		...(measured[r.metric].samples && { samples: measured[r.metric].samples }),
	}))
	writeFileSync(
		'bench/results.json',
		`${JSON.stringify(results, null, '\t')}\n`
	)

	if (json) console.log(JSON.stringify(results, null, 2))
	for (const r of results) {
		const delta =
			r.delta_pct === null
				? ''
				: ` (${r.delta_pct >= 0 ? '+' : ''}${r.delta_pct}% on ${show(r.baseline, r.unit)})`
		const budget = r.budget === null ? '' : `, budget ${show(r.budget, r.unit)}`
		const vs = ref
			? `, ${ref}: ${show(r.base, r.unit)}${r.vs_base_pct === null ? '' : ` (${change(r)})`}`
			: ''
		say(
			`${r.status.padEnd(8)} ${r.metric.padEnd(36)} ${show(r.value, r.unit).padStart(12)}${delta}${budget}${vs}`
		)
		// A shared CARGO_TARGET_DIR can hold another branch's old build: show which file was measured.
		const file = measured[r.metric].file
		if (file)
			say(
				`${''.padEnd(9)}${file}, built ${statSync(file).mtime.toISOString().slice(0, 16)}`
			)
	}
	if (markdown)
		writeFileSync(
			markdown,
			`${summary(results, timed.length > 0, sameCode)}${table(results, ref)}`
		)
	for (const r of failures(results)) {
		if (!argv.includes('--report-only')) failed = true
		console.error(
			`\n${r.metric} is ${show(r.value, r.unit)}, over its budget of ${show(r.budget, r.unit)}.\n` +
				`  Find the cause: ${explain[r.metric]}\n` +
				`  If the growth is worth it, raise the budget and say why: pnpm bench ${r.metric.split('.')[0]} --accept "<reason>"\n`
		)
	}
	if (process.env.GITHUB_REF === 'refs/heads/main')
		for (const r of nearBudget(results))
			say(
				`::warning title=Near its size budget::${r.metric} is ${show(r.value, r.unit)}, ${Math.round((r.value / r.budget) * 100)}% of its budget of ${show(r.budget, r.unit)}. Shrink it, or accept a new baseline (docs/performance.md).`
			)
	const fresh = results.filter(
		(r) => r.status === 'new' || r.status === 'improved'
	)
	if (fresh.length && !reason)
		say(
			`\n${fresh.map((r) => r.metric).join(', ')}: new or smaller than the baseline. Lock it in: pnpm bench <group> --accept "<reason>"`
		)
	return failed ? 1 : 0
}

const signed = (n) => `${n >= 0 ? '+' : ''}${n}%`

/** A change in words: a timing's percentage shows only when its runs back it. */
const change = (r) =>
	r.vs_base_pct === null
		? '-'
		: r.verdict === undefined
			? signed(r.vs_base_pct)
			: r.verdict === 'none'
				? 'no clear change'
				: r.verdict === null
					? 'too few runs to say'
					: `${signed(r.vs_base_pct)} ${r.verdict}`

/** The timings in one sentence, above the table. */
export function summary(results, timed, sameCode) {
	if (!timed) return ''
	if (sameCode)
		return '**Timings:** not run. This change leaves the core as it is, so they could only show noise.\n\n'
	const clear = results.filter((r) => r.verdict && r.verdict !== 'none')
	return clear.length
		? `**Timings:** ${clear.map((r) => `\`${r.metric}\` ${change(r)}`).join(', ')}.\n\n`
		: '**Timings:** no clear change.\n\n'
}

/** A value, with the lowest and highest sample when it is a timing. */
const spread = (value, samples, unit) =>
	samples?.length
		? `${show(value, unit)} (${show(Math.min(...samples), unit)} to ${show(Math.max(...samples), unit)})`
		: show(value, unit)

/** The results as a Markdown table, for the PR comment. */
export function table(results, ref) {
	const head = ref
		? `| Metric | ${ref} | This change | Change | Budget |\n|---|---|---|---|---|`
		: '| Metric | Value | Budget |\n|---|---|---|'
	const rows = results.map((r) => {
		const budget =
			r.budget === null
				? 'trend'
				: `${show(r.budget, r.unit)}${r.status === 'over' ? ' **over**' : ''}`
		if (!ref) return `| ${r.metric} | ${show(r.value, r.unit)} | ${budget} |`
		return `| ${r.metric} | ${spread(r.base, r.base_samples, r.unit)} | ${spread(r.value, r.samples, r.unit)} | ${change(r)} | ${budget} |`
	})
	return `${head}\n${rows.join('\n')}\n`
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
	process.exitCode = await main(process.argv.slice(2))
