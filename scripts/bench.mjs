// Holds Waft's size and connection counts to the budgets in bench/budgets.json (#268).
//   pnpm bench [group...] [--accept "<reason>"] [--explain]
// Groups: web, wasm, desktop, android, counts. With no group it runs every group whose
// build output exists and says how to build the rest; a named group must have its output.
// Writes bench/results.json. Exits 1 when a metric is over its budget.
import { execFileSync } from 'node:child_process'
import {
	existsSync,
	readdirSync,
	readFileSync,
	statSync,
	writeFileSync,
} from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { brotliCompressSync, constants } from 'node:zlib'

const BUDGETS = 'bench/budgets.json'
// A budget sits this far above its baseline, so growth since the last --accept stays small.
const HEADROOM = 0.05

/** Compares measured values with their budgets; pure, so bench.test.mjs can check it. */
export function compare(budgets, measured) {
	return Object.entries(measured).map(([metric, { value, unit }]) => {
		const { baseline = null, budget = null } = budgets[metric] ?? {}
		const delta_pct = baseline
			? round(((value - baseline) / baseline) * 100)
			: null
		const status =
			budget === null
				? 'new'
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
	for (const [metric, { value, unit }] of Object.entries(measured))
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

const round = (n) => Math.round(n * 10) / 10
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
			return {
				'web.entry.js': bytes(sum(entry, brotli)),
				'web.js': bytes(
					sum(
						assets.filter((f) => f.endsWith('.js')),
						brotli
					)
				),
				'web.css': bytes(
					sum(
						assets.filter((f) => f.endsWith('.css')),
						brotli
					)
				),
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
			'cargo test -p waft-core --lib bench_counts -- --ignored --nocapture runs the scenario. Each new connection costs at least one round trip: reuse the one already open to that device.',
		ready: () => true,
		measure() {
			const out = execFileSync(
				'cargo',
				[
					'test',
					'-q',
					'-p',
					'waft-core',
					'--lib',
					'tests_network::bench_counts',
					'--',
					'--ignored',
					'--exact',
					'--nocapture',
				],
				{ encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }
			)
			const line = out.split('\n').find((l) => l.startsWith('BENCH '))
			if (!line) throw new Error(`bench_counts printed no BENCH line:\n${out}`)
			const counts = JSON.parse(line.slice(6))
			return Object.fromEntries(
				Object.entries(counts).map(([m, value]) => [
					m,
					{ value, unit: 'count' },
				])
			)
		},
	},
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
const show = (value, unit) => (unit === 'bytes' ? kb(value) : String(value))

function main(argv) {
	const acceptAt = argv.indexOf('--accept')
	const reason = acceptAt >= 0 ? argv[acceptAt + 1] : undefined
	if (acceptAt >= 0 && (!reason || reason.startsWith('--'))) {
		console.error(
			'--accept needs a reason: pnpm bench web --accept "three.js for the 3D faces"'
		)
		return 1
	}
	const named = argv.filter(
		(a, i) => !a.startsWith('--') && (acceptAt < 0 || i !== acceptAt + 1)
	)
	const unknown = named.filter((g) => !groups[g])
	if (unknown.length) {
		console.error(
			`Unknown group ${unknown.join(', ')}. Groups: ${Object.keys(groups).join(', ')}.`
		)
		return 1
	}
	// Without the budgets every metric would pass as new.
	if (!existsSync(BUDGETS)) {
		console.error(
			`${BUDGETS} is missing. Restore it: git checkout -- ${BUDGETS}`
		)
		return 1
	}
	const budgets = JSON.parse(readFileSync(BUDGETS, 'utf8'))
	const run = named.length ? named : Object.keys(groups)
	let failed = false
	const measured = {}
	const explain = {}
	for (const g of run) {
		const group = groups[g]
		if (!group.ready()) {
			const message = `${g}: no build output. Build it first: ${group.build}`
			if (named.length) {
				console.error(message)
				failed = true
			} else console.log(`skip  ${message}`)
			continue
		}
		for (const [metric, m] of Object.entries(group.measure())) {
			measured[metric] = m
			explain[metric] = group.explain
		}
		if (argv.includes('--explain') && group.details)
			console.log(group.details())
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
			`Accepted ${Object.keys(measured).length} baselines into ${BUDGETS}. Commit it with the change.`
		)
	}
	const results = compare(
		reason ? accept(budgets, measured, reason) : budgets,
		measured
	)
	writeFileSync(
		'bench/results.json',
		`${JSON.stringify(results, null, '\t')}\n`
	)

	for (const r of results) {
		const delta =
			r.delta_pct === null
				? ''
				: ` (${r.delta_pct >= 0 ? '+' : ''}${r.delta_pct}% on ${show(r.baseline, r.unit)})`
		const budget =
			r.budget === null ? 'no budget' : `budget ${show(r.budget, r.unit)}`
		console.log(
			`${r.status.padEnd(8)} ${r.metric.padEnd(22)} ${show(r.value, r.unit).padStart(12)}${delta}, ${budget}`
		)
		// A shared CARGO_TARGET_DIR can hold another branch's old build: show which file was measured.
		const file = measured[r.metric].file
		if (file)
			console.log(
				`${''.padEnd(9)}${file}, built ${statSync(file).mtime.toISOString().slice(0, 16)}`
			)
	}
	for (const r of results.filter((r) => r.status === 'over')) {
		failed = true
		console.error(
			`\n${r.metric} is ${show(r.value, r.unit)}, over its budget of ${show(r.budget, r.unit)}.\n` +
				`  Find the cause: ${explain[r.metric]}\n` +
				`  If the growth is worth it, say why: pnpm bench ${r.metric.split('.')[0]} --accept "<reason>"`
		)
	}
	const fresh = results.filter(
		(r) => r.status === 'new' || r.status === 'improved'
	)
	if (fresh.length && !reason)
		console.log(
			`\n${fresh.map((r) => r.metric).join(', ')}: new or smaller than the baseline. Lock it in: pnpm bench <group> --accept "<reason>"`
		)
	return failed ? 1 : 0
}

if (import.meta.url === pathToFileURL(process.argv[1]).href)
	process.exitCode = main(process.argv.slice(2))
