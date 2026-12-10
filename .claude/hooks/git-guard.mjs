// PreToolUse hook: blocks git commands that hurt other threads or skip the checks.
// Each rule pairs a pattern with the message the agent sees; scripts/git-guard.test.mjs covers them.
import { spawnSync } from 'node:child_process'
import { resolve } from 'node:path'

const RULES = [
	[
		// Other threads share this checkout, and the brand thread owns docs/brand/ and src-tauri/icons/.
		/\bgit\s+(?:-C\s+\S+\s+)?add\b[^;&|\n]*?\s["']?(?:-A|--all|\.|-u|--update|:\/)["']?(?=\s|$|[;&|])/,
		"Stage explicit paths (git add <path>): a broad add sweeps in other threads' files, such as docs/brand/ and src-tauri/icons/.",
	],
	[
		// commit -a, -am, --all stage every tracked change, like a broad add.
		/\bgit\s+(?:-C\s+\S+\s+)?commit\b[^;&|\n]*?\s(?:--all|-[a-zA-Z]*a[a-zA-Z]*)(?=\s|$|[;&|])/,
		"Stage explicit paths (git add <path>), then commit without -a: it sweeps in every tracked change, including other threads' files.",
	],
	[
		/\bgit\s+(?:-C\s+\S+\s+)?push\b[^;&|\n]*?\s["']?--no-verify\b/,
		'Push without --no-verify: the pre-push hook is the fast half of CI, and a skipped hook has broken main before. Fix what it reports (docs-only branches already skip it).',
	],
	[
		// -d is --delete-branch, alone or among the other flag-only letters (-sd, -dr).
		/\bgh\s+pr\s+merge\b[^;&|\n]*?\s(?:--delete-branch|-[smr]*d[smr]*)(?=\s|$|[;&|=])/,
		'Merge without --delete-branch (-d): after merging, gh switches the local checkout to main, which can be the shared checkout other threads use. Clean up the remote branch with git push origin --delete <branch> (docs/branch-workflow.md).',
	],
]

// Commands that move or rewrite the working tree: harmless in your own worktree, but in the shared
// main checkout they change files under every other thread working there.
const SHARED_CHECKOUT =
	/\bgit\s+(?:-C\s+(\S+)\s+)?(?:checkout|switch|reset|stash(?!\s+(?:list|show)\b)|pull)(?=\s|$|[;&|])/
const SHARED_MESSAGE =
	'This is the shared main checkout: leave it to other threads (no checkout, switch, reset, stash or pull there). Work in your own worktree off origin/main (docs/branch-workflow.md).'

// The main worktree is the one whose git dir is the common dir; a linked worktree has its own.
function isMainWorktree(dir) {
	const result = spawnSync(
		'git',
		[
			'-C',
			dir,
			'rev-parse',
			'--path-format=absolute',
			'--git-dir',
			'--git-common-dir',
		],
		{ encoding: 'utf8' }
	)
	if (result.status !== 0) return false
	const [gitDir, commonDir] = result.stdout.trim().split(/\r?\n/)
	return Boolean(gitDir) && resolve(gitDir) === resolve(commonDir)
}

let input = ''
for await (const chunk of process.stdin) input += chunk
const event = JSON.parse(input)
const command = event.tool_input?.command ?? ''
// A quoted message (-m, -am, --message, -F, --file) is dropped first, so prose like "fix -a parsing"
// passes; other quoted arguments, such as "." or "--no-verify", are still matched.
const unquoted = command.replace(
	/(\s(?:-[a-zA-Z]*[mF]|--message|--file)(?:=|\s+))(?:"(?:[^"\\]|\\.)*"|'[^']*')/g,
	'$1""'
)
const broken = RULES.find(([pattern]) => pattern.test(unquoted))
if (broken) {
	console.error(broken[1])
	process.exit(2)
}

const shared = unquoted.match(SHARED_CHECKOUT)
if (shared) {
	const cwd = event.cwd ?? process.cwd()
	const dir = shared[1]
		? resolve(cwd, shared[1].replace(/^["']|["']$/g, ''))
		: cwd
	if (isMainWorktree(dir)) {
		console.error(SHARED_MESSAGE)
		process.exit(2)
	}
}
