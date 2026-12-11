// Fails when a Markdown file names a repository path in `backticks` that no longer exists, so a
// moved file takes its mentions along. A path is checked when it starts with one of the repo's
// top-level folders (`docs/ios.md`, also inside a command), or is a bare `NAME.md`. Placeholders,
// globs, fenced blocks and gitignored build output are not.
import { execFileSync, spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

// Records of their day, and the brand thread's own files.
const SKIP = /^(vendor|docs\/(brand|plans|research))\//

/** Paths named in `text` that are not in `files`: [{ line, path }]. */
export function missingPaths(text, files) {
	const known = new Set(files)
	const names = new Set()
	for (const file of files) {
		const parts = file.split('/')
		names.add(parts.at(-1))
		for (let i = 1; i < parts.length; i++)
			known.add(parts.slice(0, i).join('/'))
	}
	const folders = new Set(
		files.filter((f) => f.includes('/')).map((f) => f.split('/')[0])
	)
	const prose = text.replace(/^(\s*)```[\s\S]*?^\s*```/gm, (block) =>
		block.replace(/[^\n]/g, '')
	)
	return prose.split('\n').flatMap((line, i) =>
		[...line.matchAll(/`([^`]+)`/g)]
			.flatMap(([, code]) => code.split(/[\s"'=]+/))
			.filter((word) => !/[<>*{}$…()|\\]|\.\.\./.test(word))
			.map((word) => word.replace(/(:\d.*|#.*)$/, '').replace(/[/,;:.]+$/, ''))
			.filter((path) =>
				path.includes('/')
					? folders.has(path.split('/')[0]) && !known.has(path)
					: /^[\w-]+\.md$/.test(path) && !names.has(path)
			)
			.map((path) => ({ line: i + 1, path }))
	)
}

/** Build output and secrets: named in docs, absent from git on purpose. */
function ignored(paths) {
	// The slash matches folder-only patterns for a folder that isn't there.
	const { stdout } = spawnSync('git', ['check-ignore', '--stdin'], {
		input: paths.flatMap((p) => [p, `${p}/`]).join('\n'),
		encoding: 'utf8',
	})
	return new Set(stdout.split('\n').map((p) => p.replace(/\/$/, '')))
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
	const files = execFileSync(
		'git',
		['ls-files', '--cached', '--others', '--exclude-standard'],
		{ encoding: 'utf8' }
	)
		.trim()
		.split('\n')
	const missing = files
		.filter((file) => file.endsWith('.md') && !SKIP.test(file))
		.flatMap((file) =>
			missingPaths(readFileSync(file, 'utf8'), files).map((m) => ({
				file,
				...m,
			}))
		)
	const skip = ignored(missing.map((m) => m.path))
	const errors = missing.filter((m) => !skip.has(m.path))
	for (const { file, line, path } of errors)
		console.error(
			`${file}:${line}: \`${path}\` is not in the repository. Point it at the file's new place, or drop it.`
		)
	process.exit(errors.length ? 1 : 0)
}
