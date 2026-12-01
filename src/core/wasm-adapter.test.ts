import { readFileSync } from 'node:fs'
import { expect, test } from 'vitest'
import { commands } from './bindings'
import { browserShell } from './wasm-adapter'

// The wasm adapter forwards every generated Tauri command by name to
// `WaftCore.call` in crates/waft-web, except the shell's own commands, which
// the page does itself. This keeps both lists in step with the generated ones.
test('the browser handles exactly the generated commands', () => {
	const source = readFileSync('crates/waft-web/src/lib.rs', 'utf8')
	const body = source.slice(source.indexOf('match command.as_str()'))
	const inCore = [...body.matchAll(/^\s+"(\w+)" =>/gm)].map((m) => m[1] ?? '')
	const inPage = Object.keys(browserShell)
	expect(inCore.filter((name) => inPage.includes(name))).toEqual([])
	expect([...inCore, ...inPage].sort()).toEqual(Object.keys(commands).sort())
})
