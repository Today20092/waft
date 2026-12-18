import { type ChildProcess, execFileSync, spawn } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import { createReadStream, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { readFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, type Page, test } from '@playwright/test'

// The real browser core against the real `peerdrop` command, over the public relay: a file
// each way through the UI, and the memory it took. Needs the browser core, as
// transfer.spec.ts does, and PEERDROP=<path to the built command>.
const command = process.env.PEERDROP ?? ''
// Small, because n0's relay passes about 40 KB/s. PEERDROP_MB=300 with a relay of your own
// shows that memory stays flat.
const MB = Number(process.env.PEERDROP_MB) || 2
test.skip(!command, 'PEERDROP does not name the peerdrop command')
test.setTimeout(900_000)

const digest = async (path: string) => {
	const hash = createHash('sha256')
	for await (const chunk of createReadStream(path)) hash.update(chunk)
	return hash.digest('hex')
}

let dir: string
let server: ChildProcess | undefined
const at = (name: string) => join(dir, name)
const run = (...args: string[]) =>
	execFileSync(command, [...args, '--home', at('home')], { stdio: 'pipe' })

/** A link for one action, read from the file the command wrote it to. */
async function link(name: string, ...args: string[]) {
	run('token', 'create', ...args, '--link-file', at(name))
	return (await readFile(at(name), 'utf8')).trim()
}

test.beforeEach(async () => {
	dir = mkdtempSync(join(tmpdir(), 'peerdrop-web-'))
	const block = randomBytes(1024 * 1024)
	const body = Buffer.concat(Array.from({ length: MB }, () => block))
	for (let i = 0; i < MB; i++) body.writeUInt32LE(i, i * block.length)
	writeFileSync(at('big.bin'), body)
	server = spawn(command, ['serve', '--home', at('home')], {
		stdio: ['ignore', 'pipe', 'ignore'],
	})
	// Its first line says it serves.
	await new Promise((ready) => server?.stdout?.once('data', ready))
})

test.afterEach(async () => {
	const ended = new Promise((done) => server?.once('exit', done))
	server?.kill()
	await ended
	rmSync(dir, { recursive: true, force: true })
})

/** Opens `path` in a page that reports how much memory the core and the page hold. */
async function open(page: Page, path: string) {
	await page.setViewportSize({ width: 390, height: 844 })
	await page.addInitScript(() => {
		const w = window as {
			showSaveFilePicker?: unknown
			showDirectoryPicker?: unknown
			wasmMemory?: WebAssembly.Memory
		}
		delete w.showSaveFilePicker
		delete w.showDirectoryPicker
		const load = WebAssembly.instantiateStreaming
		WebAssembly.instantiateStreaming = async (...args) => {
			const loaded = await load.apply(WebAssembly, args)
			// Small codecs load too; the core is the one wasm-bindgen starts.
			if ('__wbindgen_start' in loaded.instance.exports)
				w.wasmMemory = loaded.instance.exports.memory as WebAssembly.Memory
			return loaded
		}
	})
	await page.goto(path)
	// Firefox exposes the WASM memory but not Chromium's heap profiler.
	const cdp =
		test.info().project.use.browserName === 'firefox'
			? undefined
			: await page.context().newCDPSession(page)
	let peak = 0
	const timer = setInterval(async () => {
		if (!cdp) return
		// Array buffers live outside the JS heap, so they are counted too.
		const heap = await cdp
			.send('Runtime.getHeapUsage')
			.catch(() => ({ usedSize: 0, backingStorageSize: 0 }))
		peak = Math.max(
			peak,
			heap.usedSize +
				((heap as { backingStorageSize?: number }).backingStorageSize ?? 0)
		)
	}, 250)
	return async () => {
		clearInterval(timer)
		const wasm = await page.evaluate(
			() =>
				(window as { wasmMemory?: WebAssembly.Memory }).wasmMemory?.buffer
					.byteLength ?? 0
		)
		return {
			wasmMB: Math.round(wasm / 1e6),
			pageMB: cdp ? Math.round(peak / 1e6) : null,
		}
	}
}

/** The core's memory never grows with the file. */
function bounded(
	memory: { wasmMB: number; pageMB: number | null },
	way: string
) {
	console.log(`${way} ${MB} MB: ${JSON.stringify(memory)}`)
	test.info().annotations.push({
		type: way,
		description: JSON.stringify(memory),
	})
	expect(memory.wasmMB, 'the core never loaded').toBeGreaterThan(0)
	expect(memory.wasmMB).toBeLessThan(64)
}

test('a browser sends a file to a PeerDrop program', async ({ page }) => {
	const to = await link('push.secret', '--into', at('inbox'))
	const memory = await open(page, '/receive')
	await page.getByRole('textbox', { name: 'Link or code' }).fill(to)
	await page.getByRole('button', { name: 'Choose files to send' }).click()
	const sheet = page.getByRole('dialog', { name: /^Send to/ })
	if (test.info().project.use.browserName === 'firefox') {
		// Playwright's Firefox picker fires cancel before setFiles delivers change.
		await page.evaluate(() => {
			const click = HTMLInputElement.prototype.click
			HTMLInputElement.prototype.click = function () {
				HTMLInputElement.prototype.click = click
				this.addEventListener(
					'cancel',
					(event) => event.stopImmediatePropagation(),
					{
						capture: true,
						once: true,
					}
				)
				click.call(this)
			}
		})
	}
	const chooser = page.waitForEvent('filechooser')
	await sheet.getByRole('button', { name: 'Files', exact: true }).click()
	await (await chooser).setFiles(at('big.bin'))
	// It goes by itself after the seconds Undo stays on screen.
	await expect(page.getByRole('main')).toContainText('An app: Delivered', {
		timeout: 800_000,
	})
	expect(await digest(join(at('inbox'), 'big.bin'))).toBe(
		await digest(at('big.bin'))
	)
	bounded(await memory(), 'send')
})

test('a browser receives a file from a PeerDrop program', async ({ page }) => {
	const from = await link('pull.secret', '--share', at('big.bin'))
	const memory = await open(page, '/receive')
	await page.getByRole('textbox', { name: 'Link or code' }).fill(from)
	const download = page.waitForEvent('download', { timeout: 800_000 })
	await page
		.getByRole('button', { name: 'Receive', exact: true })
		.last()
		.click()
	expect(await digest(await (await download).path())).toBe(
		await digest(at('big.bin'))
	)
	bounded(await memory(), 'receive')
})
