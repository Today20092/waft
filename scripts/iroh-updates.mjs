// Tells us when Waft's iroh crates fall behind crates.io. Dependabot can't see the vendored
// forks, so this compares what Waft uses (Cargo.lock, or vendor/*/Cargo.toml) with each crate's
// newest stable release and prints a Markdown table. Always exits 0.
// --issue: opens or updates the "iroh updates available" issue through `gh`, and closes it
// once everything is current. Run weekly by .github/workflows/iroh-updates.yml; the upgrade
// recipe is docs/updating-iroh.md.
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const TITLE = 'iroh updates available'
const MANIFESTS = [
	'crates/waft-core',
	'crates/waft-holder',
	'crates/waft-web',
	'crates/peerdrop',
	'crates/peerdrop-cli',
]
const VENDORED = ['iroh-blobs', 'swarm-discovery']

/** Names of `iroh` and `iroh-*` dependencies in a Cargo.toml, any section. */
export function irohDeps(toml) {
	return [...toml.matchAll(/^(iroh(?:-[\w-]+)?)\s*=/gm)].map((m) => m[1])
}

/** The package's own version from a Cargo.toml. */
export function packageVersion(toml) {
	return toml.match(/^\[package\][^[]*?^version\s*=\s*"([^"]+)"/ms)?.[1]
}

/** Highest locked version of each package in a Cargo.lock. */
export function lockedVersions(lock) {
	const out = new Map()
	for (const m of lock.matchAll(/^name = "([^"]+)"\nversion = "([^"]+)"/gm))
		if (!out.has(m[1]) || newer(m[2], out.get(m[1]))) out.set(m[1], m[2])
	return out
}

/** True when stable version `a` is newer than `b` (x.y.z, pre-release tags ignored). */
export function newer(a, b) {
	const pa = a.split(/[-+]/)[0].split('.').map(Number)
	const pb = b.split(/[-+]/)[0].split('.').map(Number)
	for (let i = 0; i < 3; i++)
		if ((pa[i] ?? 0) !== (pb[i] ?? 0)) return (pa[i] ?? 0) > (pb[i] ?? 0)
	return false
}

export function table(rows) {
	const lines = [
		'| Crate | In use | Latest | |',
		'| --- | --- | --- | --- |',
		...rows.map(
			(r) =>
				`| ${r.name}${r.vendored ? ' (vendored)' : ''} | ${r.used} | ${r.latest ?? '?'} | ${r.behind ? 'update' : r.latest ? 'current' : 'lookup failed'} |`
		),
	]
	return lines.join('\n')
}

async function latest(name) {
	const res = await fetch(`https://crates.io/api/v1/crates/${name}`, {
		headers: { 'User-Agent': 'waft-iroh-updates' },
	})
	if (!res.ok) return undefined
	return (await res.json()).crate?.max_stable_version
}

function gh(args, input) {
	return execFileSync('gh', args, { encoding: 'utf8', input })
}

function syncIssue(behind, body) {
	const open = JSON.parse(
		gh([
			'issue',
			'list',
			'--state',
			'open',
			'--search',
			`"${TITLE}" in:title`,
			'--json',
			'number,title',
		])
	).find((i) => i.title === TITLE)
	if (behind && open)
		gh(['issue', 'edit', String(open.number), '--body-file', '-'], body)
	else if (behind)
		gh(['issue', 'create', '--title', TITLE, '--body-file', '-'], body)
	else if (open)
		gh([
			'issue',
			'close',
			String(open.number),
			'--comment',
			'All iroh crates are current.',
		])
}

async function main() {
	const read = (p) => readFileSync(new URL(`../${p}`, import.meta.url), 'utf8')
	const locked = lockedVersions(read('Cargo.lock'))
	const names = new Set(
		MANIFESTS.flatMap((m) => irohDeps(read(`${m}/Cargo.toml`)))
	)
	const rows = []
	for (const name of VENDORED) {
		names.delete(name)
		rows.push({
			name,
			vendored: true,
			used: packageVersion(read(`vendor/${name}/Cargo.toml`)),
		})
	}
	for (const name of [...names].sort())
		rows.push({ name, used: locked.get(name) })
	for (const r of rows) {
		r.latest = await latest(r.name)
		r.behind = Boolean(r.latest && r.used && newer(r.latest, r.used))
	}
	const behind = rows.some((r) => r.behind)
	const body = `${behind ? 'Some iroh crates are behind crates.io.' : 'All iroh crates are current.'} Upgrade recipe: \`docs/updating-iroh.md\`.\n\n${table(rows)}\n`
	console.log(body)
	if (process.argv.includes('--issue')) {
		// A failed lookup shouldn't close the issue as if everything were current.
		if (!behind && rows.some((r) => !r.latest)) return
		syncIssue(behind, body)
	}
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await main()
