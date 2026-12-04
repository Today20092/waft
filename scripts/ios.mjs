#!/usr/bin/env node
// Runs `tauri ios <args>` with "staticlib" added to the shell's crate types, and
// puts src-tauri/Cargo.toml back afterwards. iOS links the shell as a static
// library; desktop builds leave it out because it writes a ~535 MB archive on
// every build. Usage: pnpm ios init | pnpm ios build --target aarch64-sim --debug
//
// Xcode's "Build Rust Code" phase calls this script too (src-tauri/gen/apple/project.yml),
// so a build started from Xcode links. It runs the CLI with node, not pnpm:
// Xcode strips CI from the environment, and pnpm then tries to reinstall node_modules.
import { spawnSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const manifest = new URL('../src-tauri/Cargo.toml', import.meta.url)
const cli = fileURLToPath(
	new URL('../node_modules/@tauri-apps/cli/tauri.js', import.meta.url)
)
const original = readFileSync(manifest, 'utf8')
const desktop = 'crate-type = ["cdylib", "rlib"]'
const ios = 'crate-type = ["staticlib", "cdylib", "rlib"]'
// Nested call (Xcode's phase during `pnpm ios build`): the outer one restores.
const patch = !original.includes(ios)
if (patch && !original.includes(desktop)) {
	console.error(`scripts/ios.mjs: ${desktop} not found in src-tauri/Cargo.toml`)
	process.exit(1)
}
const restore = () => patch && writeFileSync(manifest, original)
if (patch) writeFileSync(manifest, original.replace(desktop, ios))
process.on('SIGINT', () => {
	restore()
	process.exit(130)
})

let status = 1
try {
	const run = spawnSync(
		process.execPath,
		[cli, 'ios', ...process.argv.slice(2)],
		{ stdio: 'inherit' }
	)
	status = run.status ?? 1
} finally {
	restore()
}
process.exit(status)
