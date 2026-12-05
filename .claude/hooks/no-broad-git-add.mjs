// PreToolUse hook: blocks `git add -A`, `git add --all` and `git add .`. Other threads share this
// checkout, and the brand thread owns docs/brand/ and src-tauri/icons/, so stage explicit paths.
let input = ''
for await (const chunk of process.stdin) input += chunk
const command = JSON.parse(input).tool_input?.command ?? ''
if (
	/\bgit\s+(?:-C\s+\S+\s+)?add\b[^;&|\n]*?\s(?:-A|--all|\.)(?=\s|$|[;&|])/.test(
		command
	)
) {
	console.error(
		"Stage explicit paths (git add <path>): a broad add sweeps in other threads' files, such as docs/brand/ and src-tauri/icons/."
	)
	process.exit(2)
}
