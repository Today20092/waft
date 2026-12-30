// Real transfers between the Waft desktop app and other PeerDrop programs, on one Windows PC.
//
//     pnpm tauri build --debug --no-bundle
//     cargo install --locked --git https://github.com/Today20092/peerdrop peerdrop-cli --root <folder>
//     node scripts/peerdrop-app-check.mjs <folder with waft.exe and peerdrop.exe>
//
// It drives the app's own window, with its own data folder, so an installed Waft is left alone.
// With `uv` installed and PEERDROP_PYTHON naming the `interop/python` folder of a PeerDrop
// checkout, it also runs that Python implementation against the app.

import { spawn, spawnSync } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { chromium } from '@playwright/test'

const bin = resolve(process.argv[2] ?? 'target/debug')
const work = mkdtempSync(join(tmpdir(), 'peerdrop-app-'))
const at = (...parts) => join(work, ...parts)
const python =
	process.env.PEERDROP_PYTHON && resolve(process.env.PEERDROP_PYTHON)
const PORT = 9437
const started = []
let failed = 0

const check = (what, good, detail = '') => {
	if (!good) failed++
	console.log(good ? 'PASS' : 'FAIL', what, good ? '' : detail)
}
const until = async (what, test, seconds = 30) => {
	const end = Date.now() + seconds * 1000
	for (;;) {
		const got = await test()
		if (got) return got
		if (Date.now() > end) throw new Error(`never happened: ${what}`)
		await sleep(200)
	}
}
const digest = (path) =>
	createHash('sha256').update(readFileSync(path)).digest('hex')
const start = (exe, args, options = {}) => {
	const child = spawn(exe, args, {
		stdio: ['ignore', 'pipe', 'pipe'],
		...options,
	})
	child.out = ''
	child.stdout.on('data', (d) => (child.out += d))
	child.stderr.on('data', (d) => (child.out += d))
	child.ended = new Promise((done) => child.on('exit', done))
	started.push(child)
	return child
}
/** The command as a script uses it: one JSON reply on stdout. */
const peerdrop = async (...args) => {
	const child = spawn(join(bin, 'peerdrop.exe'), [...args, '--home', at('cli')])
	let out = ''
	child.stdout.on('data', (d) => (out += d))
	started.push(child)
	const code = await new Promise((done) => child.on('exit', done))
	let reply = {}
	try {
		reply = JSON.parse(out.trim().split('\n').at(-1))
	} catch {}
	return { code, reply, out }
}
const stop = (child) => {
	if (child.exitCode === null)
		spawnSync('taskkill', ['/T', '/F', '/PID', String(child.pid)])
}

async function main() {
	for (const dir of ['app', 'in', 'only-here', 'album/sub', 'cli-in', 'py-in'])
		mkdirSync(at(dir), { recursive: true })
	writeFileSync(at('hello.txt'), 'hello')
	writeFileSync(at('album/a.txt'), 'a')
	writeFileSync(at('album/sub/b.bin'), randomBytes(3_000_000))
	writeFileSync(at('big.bin'), randomBytes(300_000_000))

	start(join(bin, 'waft.exe'), [], {
		env: {
			...process.env,
			WAFT_DATA_DIR: at('app'),
			WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
		},
	})
	const browser = await until('the window opens', () =>
		chromium.connectOverCDP(`http://127.0.0.1:${PORT}`).catch(() => null)
	)
	const page = await until(
		'the page loads',
		() => browser.contexts()[0]?.pages()[0]
	)
	const invoke = (name, args) =>
		page.evaluate(
			([n, a]) => window.__TAURI_INTERNALS__.invoke(n, a),
			[name, args]
		)
	const go = (path) =>
		page.evaluate((p) => {
			history.pushState(null, '', p)
			dispatchEvent(new PopStateEvent('popstate'))
		}, path)
	await until('the core starts', () => invoke('get_settings').catch(() => null))
	await invoke('patch_settings', {
		patch: {
			downloadDir: { kind: 'path', path: at('in') },
			discoverability: 'off',
		},
	})
	const token = (label, access, more = {}) =>
		invoke('create_app_token', {
			token: {
				label,
				access,
				ask: false,
				expiresAtMs: null,
				maxUses: null,
				...more,
			},
		})
	const linkFile = (name, link) => {
		writeFileSync(at(name), link)
		return at(name)
	}

	// --- App access, through the screen
	await go('/settings/apps')
	await page.getByRole('button', { name: 'Allow an app' }).click()
	await page.getByRole('textbox').fill('Backup script')
	await page.getByRole('switch').click()
	await page.getByRole('button', { name: 'Make its link' }).click()
	const shown = page.locator('span.font-mono', { hasText: 'peerdrop://' })
	const pushLink = linkFile('push.secret', await shown.textContent())
	await page
		.getByRole('button', { name: 'Use a v1 link for older apps' })
		.click()
	const legacyPush = linkFile('push-v1.secret', await shown.textContent())
	await page.getByRole('button', { name: 'Done' }).click()
	check(
		'the app lists what it allowed',
		await page.getByText('Backup script').first().isVisible()
	)

	let sent = await peerdrop(
		'send',
		at('hello.txt'),
		at('album'),
		'--to',
		pushLink,
		'--id',
		'one',
		'--local'
	)
	check('command -> Waft: saved', sent.code === 0, sent.out)
	check(
		'command -> Waft: every byte',
		digest(at('in/album/sub/b.bin')) === digest(at('album/sub/b.bin')) &&
			readFileSync(at('in/hello.txt'), 'utf8') === 'hello'
	)
	sent = await peerdrop('retry', 'one')
	check(
		'the same delivery again: one copy',
		readdirSync(at('in')).length === 2,
		readdirSync(at('in')).join()
	)
	const history = await invoke('list_history')
	check(
		'History names the app',
		history.some(
			(r) => r.peerName === 'Backup script' && r.outcome.kind === 'completed'
		),
		JSON.stringify(history)
	)

	// --- A token that asks, into a folder of its own
	const asks = await token(
		'Asking agent',
		{ kind: 'send', folder: at('only-here') },
		{ ask: true }
	)
	const askLink = linkFile('ask.secret', asks.link)
	let sending = peerdrop('send', at('hello.txt'), '--to', askLink, '--local')
	const title = page.getByText('Asking agent wants to send you files')
	await title.waitFor()
	check(
		'the question names the folder',
		await page.getByText(/only-here/).isVisible()
	)
	await page.getByRole('button', { name: 'Accept' }).click()
	sent = await sending
	check('asked and accepted', sent.code === 0, sent.out)
	check('it lands in its own folder', existsSync(at('only-here/hello.txt')))
	// Accepting opens what arrived, over whatever comes next.
	await page.getByRole('button', { name: 'Close', exact: true }).click()
	sending = peerdrop('send', at('album/a.txt'), '--to', askLink, '--local')
	await title.waitFor()
	await page.getByRole('button', { name: 'Decline' }).click()
	sent = await sending
	check(
		'asked and declined',
		sent.reply.error?.reason === 'user_declined' ||
			/user_declined/.test(sent.out),
		sent.out
	)
	check('a declined file is not there', !existsSync(at('only-here/a.txt')))

	// --- Fetching from Waft
	const shares = await token('Photo frame', {
		kind: 'fetch',
		path: at('album'),
	})
	const pullLink = linkFile('pull.secret', shares.link)
	let got = await peerdrop(
		'fetch',
		'--from',
		pullLink,
		'--into',
		at('cli-in'),
		'--local'
	)
	check('Waft -> command, by fetching', got.code === 0, got.out)
	check(
		'every byte',
		existsSync(at('cli-in/album/sub/b.bin')) &&
			digest(at('cli-in/album/sub/b.bin')) === digest(at('album/sub/b.bin'))
	)
	got = await peerdrop('send', at('hello.txt'), '--to', pullLink, '--local')
	check('a link to fetch does not take files', got.code !== 0)

	// --- Waft uses the command's links
	const server = start(join(bin, 'peerdrop.exe'), [
		'serve',
		'--home',
		at('server'),
		'--inbox',
		at('cli-in'),
		'--name',
		'Command box',
		'--local',
	])
	await until('the command serves', () => server.out.trim())
	const served = (...args) =>
		spawnSync(
			join(bin, 'peerdrop.exe'),
			['token', 'create', ...args, '--home', at('server')],
			{ encoding: 'utf8' }
		)
	served('--into', at('cli-in'), '--link-file', at('to-command.secret'))
	served('--share', at('album'), '--link-file', at('from-command.secret'))
	const toCommand = readFileSync(at('to-command.secret'), 'utf8').trim()
	await invoke('send', {
		items: [
			{
				name: 'big.bin',
				size: 300_000_000,
				source: { kind: 'path', path: at('big.bin') },
			},
		],
		to: [{ kind: 'request', link: toCommand }],
	})
	await until('300 MB arrive', () => existsSync(at('cli-in/big.bin')), 90)
	check(
		'Waft -> command, 300 MB',
		digest(at('cli-in/big.bin')) === digest(at('big.bin'))
	)

	await go('/receive')
	const field = page.getByRole('textbox', { name: 'Link or code' })
	await field.fill(toCommand)
	check(
		'a link that takes files leads to Send',
		await page.getByRole('button', { name: 'Choose files to send' }).isVisible()
	)
	rmSync(at('in'), { recursive: true })
	mkdirSync(at('in'))
	await field.fill(readFileSync(at('from-command.secret'), 'utf8').trim())
	await page
		.getByRole('button', { name: 'Receive', exact: true })
		.last()
		.click()
	await until('Waft fetches the share', () =>
		existsSync(at('in/album/sub/b.bin'))
	)
	check(
		'command -> Waft, by fetching',
		digest(at('in/album/sub/b.bin')) === digest(at('album/sub/b.bin'))
	)

	// --- Nearby: seen and asked only while Everyone may see this device
	const id = (await invoke('my_device')).id
	const open = linkFile(
		'open.secret',
		shares.link.replace(/#.*/, '').replace('m=pull', 'm=push')
	)
	sent = await peerdrop('send', at('hello.txt'), '--to', open, '--local')
	check(
		'not visible: an unknown app is refused',
		/unauthorized/.test(sent.out),
		sent.out
	)
	await invoke('patch_settings', { patch: { discoverability: 'everyone' } })
	const nearby = await until(
		'Waft lists the command',
		async () =>
			(await invoke('list_nearby')).find(
				(d) => d.app === 'peerDrop' && d.name === 'Command box'
			),
		60
	).catch(() => null)
	check('Nearby: Waft finds the command', nearby)
	const found = await until(
		'the command finds Waft',
		async () => {
			const { out } = await peerdrop('discover')
			return out.includes(id)
		},
		60
	).catch(() => null)
	check('Nearby: the command finds Waft', found)
	sending = peerdrop('send', at('hello.txt'), '--to', open, '--local')
	const asked = page.getByText(/wants to send you files/)
	await asked.waitFor({ timeout: 20_000 }).catch(() => {})
	check('visible: an unknown app asks', await asked.isVisible())
	if (await asked.isVisible())
		check(
			'and is marked as unknown',
			await page.getByText(/Not in your contacts/).isVisible()
		)
	await page
		.getByRole('button', { name: 'Accept' })
		.click()
		.catch(() => {})
	sent = await sending
	check('accepted: it arrives', sent.code === 0, sent.out)

	// --- The Python implementation, which knows nothing of Waft
	if (python && spawnSync('uv', ['--version']).status === 0) {
		const py = (...args) => {
			const child = start(
				'uv',
				[
					'run',
					'--project',
					python,
					'python',
					'-m',
					'peerdrop_py',
					'--home',
					at('py'),
					...args,
				],
				{ cwd: python }
			)
			return child
		}
		mkdirSync(at('legacy/sub'), { recursive: true })
		writeFileSync(at('legacy/sub/sample.txt'), 'from Python')
		let run = py(
			'send',
			'--to-link-file',
			legacyPush,
			at('album/sub/b.bin'),
			at('legacy')
		)
		await run.ended
		check(
			'Python -> Waft, file and folder',
			existsSync(at('in/legacy/sub/sample.txt')) &&
				readFileSync(at('in/legacy/sub/sample.txt'), 'utf8') ===
					'from Python' &&
				existsSync(at('in/b.bin')) &&
				digest(at('in/b.bin')) === digest(at('album/sub/b.bin')),
			run.out
		)
		run = py(
			'fetch',
			'--link-file',
			linkFile('pull-v1.secret', shares.legacyLink),
			'--into',
			at('py-in')
		)
		await run.ended
		check(
			'Waft -> Python, by fetching',
			existsSync(at('py-in/album/sub/b.bin')) &&
				digest(at('py-in/album/sub/b.bin')) === digest(at('album/sub/b.bin')),
			run.out
		)
		run = py(
			'receive',
			'--into',
			at('py-in'),
			'--link-file',
			at('to-python.secret')
		)
		await until(
			'Python listens',
			() =>
				existsSync(at('to-python.secret')) &&
				readFileSync(at('to-python.secret'), 'utf8').trim()
		)
		await invoke('send', {
			items: [
				{
					name: 'big.bin',
					size: 300_000_000,
					source: { kind: 'path', path: at('big.bin') },
				},
			],
			to: [
				{
					kind: 'request',
					link: readFileSync(at('to-python.secret'), 'utf8').trim(),
				},
			],
		})
		await until(
			'Python has it',
			() => existsSync(at('py-in/big.bin')),
			120
		).catch(() => {})
		check(
			'Waft -> Python, 300 MB',
			existsSync(at('py-in/big.bin')) &&
				digest(at('py-in/big.bin')) === digest(at('big.bin')),
			run.out
		)
		stop(run)
	} else console.log('SKIP the Python implementation: no uv or PEERDROP_PYTHON')

	// --- Taking it back
	await go('/settings/apps')
	sending = peerdrop(
		'send',
		at('big.bin'),
		'--to',
		pushLink,
		'--id',
		'cut',
		'--attempts',
		'1'
	)
	await until('a transfer runs', async () =>
		(await invoke('list_transfers')).some((t) => !t.outcome && t.done > 0)
	)
	await page
		.getByRole('button', { name: 'Remove access for Backup script' })
		.click()
	await page.getByRole('button', { name: 'Remove', exact: true }).last().click()
	sent = await sending
	check('removing access stops what runs', sent.code !== 0, sent.out)
	check('and leaves no half file', !existsSync(at('in/big.bin')))
	sent = await peerdrop(
		'send',
		at('hello.txt'),
		'--to',
		pushLink,
		'--attempts',
		'1'
	)
	check(
		'and its link no longer works',
		/token_invalid/.test(sent.out),
		sent.out
	)
	await browser.close()
}

try {
	await main()
} catch (error) {
	failed++
	console.log('FAIL', error.message)
} finally {
	for (const child of started) stop(child)
	await sleep(2000)
	rmSync(work, {
		recursive: true,
		force: true,
		maxRetries: 10,
		retryDelay: 500,
	})
}
console.log(failed ? `${failed} failed` : 'all passed')
process.exit(failed ? 1 : 0)
