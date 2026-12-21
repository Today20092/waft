import { readFileSync } from 'node:fs'
import { expect, test } from 'vitest'
import { browserShell } from './wasm-adapter'

// The browser runs the generated commands against `WaftCore.call` in
// crates/waft-web, by Tauri name and named arguments; the shell's own
// commands are done by the page. Both lists must match the generated ones,
// argument names included, or a browser call reads the wrong value.
const bindings = readFileSync('src/core/bindings.ts', 'utf8')
const generated = [
	...bindings.matchAll(
		/^\t(\w+): \(.*?__TAURI_INVOKE(?:<[^>]*>)?\("(\w+)", (?:undefined|\{ ([^}]*) \})/gm
	),
].map(([, camel, name, args]) => ({
	camel,
	name,
	args: (args ?? '').split(', ').filter(Boolean).sort(),
}))

const source = readFileSync('crates/waft-web/src/lib.rs', 'utf8')
const body = source.slice(
	source.indexOf('match command.as_str()'),
	source.indexOf('other => settle')
)
const arms = body
	.split(/^\s+(?="\w+" =>)/m)
	.slice(1)
	.map((arm) => ({
		name: arm.match(/^"(\w+)"/)?.[1],
		args: [...arm.matchAll(/arg\("(\w+)"\)/g)].map((m) => m[1]).sort(),
	}))

test('generated bindings have no trailing whitespace', () => {
	expect(bindings).not.toMatch(/[ \t]+$/m)
})

test('the browser handles exactly the generated commands', () => {
	const inPage = Object.keys(browserShell)
	const forCore = generated.filter((c) => !inPage.includes(c.camel))
	expect(generated.length).toBeGreaterThan(30)
	expect(arms.map((a) => a.name).sort()).toEqual(
		forCore.map((c) => c.name).sort()
	)
	expect(inPage.every((name) => generated.some((c) => c.camel === name))).toBe(
		true
	)
})

test('the browser core reads each argument by its generated name', () => {
	for (const arm of arms) {
		const command = generated.find((c) => c.name === arm.name)
		expect({ name: arm.name, args: arm.args }).toEqual({
			name: arm.name,
			args: command?.args,
		})
	}
})
