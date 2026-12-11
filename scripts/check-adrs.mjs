// Two ADRs must not share a number. Branches pick the next free one in parallel, so this also
// counts ADRs that landed on origin/main since this branch left it.
import { execFileSync } from 'node:child_process'
import { readdirSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

/** Groups of two or more file names that start with the same four digits. */
export function sharedNumbers(names) {
	const byNumber = Map.groupBy(
		[...new Set(names)].filter((name) => /^\d{4}-.*\.md$/.test(name)).sort(),
		(name) => name.slice(0, 4)
	)
	return [...byNumber.values()].filter((group) => group.length > 1)
}

function addedOnMain() {
	try {
		return execFileSync(
			'git',
			[
				'diff',
				'--name-only',
				'--no-renames',
				'--diff-filter=A',
				'HEAD...origin/main',
				'--',
				'docs/adr',
			],
			{ encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }
		)
			.split('\n')
			.map((path) => path.replace('docs/adr/', ''))
	} catch {
		// CI's shallow checkout has no origin/main; there the PR is already merged with it.
		return []
	}
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
	const shared = sharedNumbers([...readdirSync('docs/adr'), ...addedOnMain()])
	for (const group of shared)
		console.error(
			`docs/adr: ${group.join(' and ')} share a number; give the newer one the next free number, and update links to it.`
		)
	process.exit(shared.length ? 1 : 0)
}
