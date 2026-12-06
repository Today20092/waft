// PreToolUse hook: blocks git commands that hurt other threads or skip the checks.
// Each rule pairs a pattern with the message the agent sees; scripts/git-guard.test.mjs covers them.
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
]

let input = ''
for await (const chunk of process.stdin) input += chunk
const command = JSON.parse(input).tool_input?.command ?? ''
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
