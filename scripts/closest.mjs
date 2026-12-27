// Only Node built-ins: scripts/worktrees runs without node_modules.

/** The option nearest to a mistyped `word`, or undefined when none is within two edits. */
export function closest(word, options) {
	const scored = options
		.map((option) => ({ option, edits: distance(word, option) }))
		.sort((a, b) => a.edits - b.edits)
	return scored[0]?.edits <= 2 ? scored[0].option : undefined
}

function distance(a, b) {
	let row = Array.from({ length: b.length + 1 }, (_, j) => j)
	for (let i = 1; i <= a.length; i++) {
		const next = [i]
		for (let j = 1; j <= b.length; j++)
			next[j] = Math.min(
				row[j] + 1,
				next[j - 1] + 1,
				row[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1)
			)
		row = next
	}
	return row[b.length]
}
