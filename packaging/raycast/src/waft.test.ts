import { chmodSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { ask, isAfter } from './waft'

/** An app whose tool runs this shell script. */
function app(script: string, version = '0.17.0') {
	const dir = mkdtempSync(join(tmpdir(), 'waft-raycast-'))
	mkdirSync(join(dir, 'Contents/MacOS'), { recursive: true })
	const tool = join(dir, 'Contents/MacOS/waft')
	writeFileSync(tool, `#!/bin/sh\n${script}\n`)
	chmodSync(tool, 0o755)
	writeFileSync(
		join(dir, 'Contents/Info.plist'),
		`<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleShortVersionString</key><string>${version}</string></dict></plist>`
	)
	return dir
}

// `plutil` is part of macOS.
describe.runIf(process.platform === 'darwin')('ask', () => {
	test('reads an answer, also one with an exit code of its own', async () => {
		const queued = app(`echo '{"sent":{"queued":true}}'; exit 3`)
		const reply = await ask(queued, ['send', '--clipboard'])
		expect(reply.sent?.queued).toBe(true)
	})

	test('passes files after its own options', async () => {
		const echoes = app(`echo "{\\"devices\\":[],\\"args\\":\\"$*\\"}"`)
		const reply = await ask(echoes, ['send', '--to', 'x', '--', '--json'])
		expect(reply).toMatchObject({ args: 'send --json --to x -- --json' })
	})

	test('says why Waft refused', async () => {
		const off = app(
			`echo '{"error":{"code":"turnedOff","message":"Off"}}'; exit 4`
		)
		await expect(ask(off, ['devices'])).rejects.toMatchObject({
			code: 'turnedOff',
			message: 'Off',
		})
	})

	test("leaves a Waft alone that hasn't got the tool yet", async () => {
		const old = app(`echo '{"devices":[]}'`, '0.16.2')
		await expect(ask(old, ['devices'])).rejects.toMatchObject({
			code: 'tooOld',
		})
	})
})

test('compares versions by number', () => {
	expect(isAfter('0.16.10', '0.16.2')).toBe(true)
	expect(isAfter('1.0.0', '0.16.2')).toBe(true)
	expect(isAfter('0.9.9', '0.16.2')).toBe(false)
	expect(isAfter('', '0.16.2')).toBe(false)
})
