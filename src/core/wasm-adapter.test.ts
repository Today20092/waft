import { readFileSync } from 'node:fs'
import { expect, test } from 'vitest'
import { commands } from './bindings'

// The wasm adapter forwards every generated Tauri command by name to
// `WaftCore.call` in crates/waft-web. This keeps that match in step with them.
test('the browser core handles exactly the generated commands', () => {
	const source = readFileSync('crates/waft-web/src/lib.rs', 'utf8')
	const body = source.slice(source.indexOf('match command.as_str()'))
	const handled = [...body.matchAll(/^\s+"(\w+)" =>/gm)].map((m) => m[1])
	expect(handled.sort()).toEqual(Object.keys(commands).sort())
})
