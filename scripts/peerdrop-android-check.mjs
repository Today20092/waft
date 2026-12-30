// Runs a debug build of Waft on an attached phone or emulator against the real `peerdrop`
// command on this computer, and compares every file that moves byte for byte.
//
//     cargo install --locked --git https://github.com/Today20092/peerdrop peerdrop-cli && scripts/android-debug.sh
//     node scripts/peerdrop-android-check.mjs <path to peerdrop> [MB]
//
// WAFT_DEVICE=<adb serial> picks the phone. A phone on this computer's network also tests Nearby;
// an emulator has a network of its own, so there it is skipped and said so.
// WAFT_DEV=1 drives Waft Dev, which was built with the same variable.

import { execFileSync, spawn } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const [command, size = '30'] = process.argv.slice(2)
if (!command)
	throw new Error('usage: peerdrop-android-check.mjs <path to peerdrop> [MB]')
const PORT = 9551
const PKG = `app.usewaft.android${process.env.WAFT_DEV ? '.dev' : ''}`
const device = process.env.WAFT_DEVICE
const work = mkdtempSync(join(tmpdir(), 'peerdrop-android-'))
const at = (name) => join(work, name)
const digest = (bytes) => createHash('sha256').update(bytes).digest('hex')
const sleep = (ms) => new Promise((done) => setTimeout(done, ms))
const adb = (...args) =>
	execFileSync('adb', [...(device ? ['-s', device] : []), ...args], {
		maxBuffer: 2 ** 30,
	})
const onPhone = (path) =>
	adb('shell', `sha256sum '${path}'`).toString().slice(0, 64)
const peerdrop = (...args) =>
	new Promise((done) => {
		const child = spawn(command, [...args, '--home', at('home')])
		let out = ''
		child.stdout.on('data', (data) => (out += data))
		child.on('close', (code) => done({ code, out }))
	})

let failed = 0
function check(what, ok, detail = '') {
	if (!ok) failed++
	console.log(ok ? 'ok  ' : 'FAIL', what, ok ? '' : detail)
}

/** The app's page, over the debugging port a debug build opens. */
async function connect() {
	adb(
		'shell',
		'am',
		'start',
		'-W',
		'-n',
		`${PKG}/app.usewaft.android.MainActivity`
	)
	const pid = adb('shell', 'pidof', PKG).toString().trim()
	adb('forward', `tcp:${PORT}`, `localabstract:webview_devtools_remote_${pid}`)
	for (let i = 0; i < 40; i++) {
		const pages = await fetch(`http://127.0.0.1:${PORT}/json`).then(
			(r) => r.json(),
			() => []
		)
		const page = pages.find((p) => p.type === 'page' && p.url.includes('tauri'))
		if (page) return new WebSocket(page.webSocketDebuggerUrl)
		await sleep(1000)
	}
	throw new Error('the app has no page to drive: is this a debug build?')
}

async function main() {
	const bytes = randomBytes(Number(size) * 1e6)
	mkdirSync(at('album/sub'), { recursive: true })
	writeFileSync(at('album/sub/a.bin'), bytes)
	const socket = await connect()
	await new Promise((ready) => socket.addEventListener('open', ready))
	const waiting = new Map()
	let next = 0
	socket.addEventListener('message', ({ data }) => {
		const { id, result } = JSON.parse(data)
		const done = waiting.get(id)
		if (typeof done === 'function') done(result)
	})
	const call = async (name, args = {}) => {
		const invoke = `window.__TAURI_INTERNALS__.invoke(${JSON.stringify(name)}, ${JSON.stringify(args)})`
		const expression = `${invoke}.then((ok) => ({ ok: ok ?? null }), (err) => ({ err }))`
		const id = ++next
		const result = await new Promise((done) => {
			waiting.set(id, done)
			socket.send(
				JSON.stringify({
					id,
					method: 'Runtime.evaluate',
					params: { expression, awaitPromise: true, returnByValue: true },
				})
			)
		})
		const value = result?.result?.value
		if (!value || 'err' in value)
			throw new Error(`${name}: ${JSON.stringify(value ?? result)}`)
		return value.ok
	}
	/** Waits until a transfer ended, and returns its state. */
	const ended = async (id) => {
		for (let i = 0; i < 300; i++) {
			const transfer = (await call('list_transfers')).find((t) => t.id === id)
			if (!transfer) return { outcome: { kind: 'gone' } }
			const states = Object.values(transfer.states).map((s) => s.kind)
			if (
				transfer.outcome ||
				states.every(
					(s) => s !== 'transferring' && s !== 'connecting' && s !== 'waiting'
				)
			)
				return { ...transfer, states }
			await sleep(1000)
		}
		throw new Error('a transfer did not end in 5 minutes')
	}

	const server = spawn(command, ['serve', '--home', at('home')])
	try {
		await new Promise((ready) => server.stdout.once('data', ready))
		await peerdrop(
			'token',
			'create',
			'--share',
			at('album'),
			'--link-file',
			at('pull')
		)
		await peerdrop(
			'token',
			'create',
			'--into',
			at('inbox'),
			'--link-file',
			at('push')
		)
		const link = (name) => readFileSync(at(name), 'utf8').trim()

		// Into the phone's Download folder, through Android's own storage.
		const folder = `/sdcard/Download/Waft`
		const before = adb(
			'shell',
			`find ${folder} -name a*.bin 2>/dev/null || true`
		).toString()
		const id = await call('receive', {
			offer: { ticket: link('pull') },
			sink: { kind: 'downloadDir' },
		})
		let end = await ended(id)
		const found = adb(
			'shell',
			`find /sdcard/Download -name 'a*.bin' -mmin -10 2>/dev/null || true`
		)
			.toString()
			.trim()
			.split(/\r?\n/)
			.filter((path) => path && !before.includes(path))
		check(
			'the phone fetches a folder a program shares',
			found.length === 1,
			JSON.stringify({ end, found })
		)
		if (found[0])
			check('every byte is on the phone', onPhone(found[0]) === digest(bytes))
		console.log('     route:', end.route)

		const inside = 'files/peerdrop-check.bin'
		writeFileSync(at('from-phone.bin'), bytes)
		adb('push', at('from-phone.bin'), '/data/local/tmp/peerdrop-check.bin')
		adb(
			'shell',
			`cat /data/local/tmp/peerdrop-check.bin | run-as ${PKG} sh -c 'mkdir -p files; cat > ${inside}'`
		)
		const sent = await call('send', {
			items: [
				{
					name: 'from-phone.bin',
					size: bytes.length,
					source: { kind: 'path', path: `/data/data/${PKG}/${inside}` },
				},
			],
			to: [{ kind: 'request', link: link('push') }],
		})
		end = await ended(sent.transfer)
		check(
			'the phone sends to a program',
			existsSync(at('inbox/from-phone.bin')),
			JSON.stringify(end)
		)
		check(
			'every byte arrived',
			digest(readFileSync(at('inbox/from-phone.bin'))) === digest(bytes)
		)

		// The other way round: the phone hands out the link.
		const made = await call('create_app_token', {
			token: {
				label: 'Phone check',
				access: { kind: 'send', folder: null },
				ask: false,
			},
		})
		writeFileSync(at('phone'), made.link)
		writeFileSync(at('to-phone.bin'), bytes)
		let reply = await peerdrop('send', at('to-phone.bin'), '--to', at('phone'))
		check(
			'a program sends to the phone with its App access link',
			reply.code === 0,
			reply.out
		)
		const landed = adb(
			'shell',
			`find /sdcard/Download -name 'to-phone*.bin' -mmin -10`
		)
			.toString()
			.trim()
			.split(/\r?\n/)
			.filter(Boolean)
		check(
			'every byte is on the phone',
			landed.length > 0 && onPhone(landed.at(-1)) === digest(bytes)
		)
		const copies = landed.length
		reply = await peerdrop('retry', JSON.parse(reply.out).id)
		check(
			'a retry keeps one copy',
			adb('shell', `find /sdcard/Download -name 'to-phone*.bin' -mmin -10`)
				.toString()
				.trim()
				.split(/\r?\n/).length === copies
		)

		await call('revoke_app_token', { id: made.token.id })
		reply = await peerdrop(
			'send',
			at('to-phone.bin'),
			'--to',
			at('phone'),
			'--attempts',
			'1'
		)
		check(
			'removing its access refuses it',
			/token_invalid/.test(reply.out),
			reply.out
		)

		if (adb('shell', 'getprop', 'ro.hardware').toString().includes('ranchu'))
			console.log('skip Nearby: an emulator is not on this network')
		else {
			const { out } = await peerdrop('discover', '--time', '15s')
			check('the phone shows in Nearby', /"app":"Waft"/.test(out), out)
		}
		for (const path of [...found, ...landed]) adb('shell', `rm -f '${path}'`)
		adb(
			'shell',
			`rm -f /data/local/tmp/peerdrop-check.bin; run-as ${PKG} rm -f ${inside}`
		)
	} finally {
		server.kill()
		socket.close()
	}
}

try {
	await main()
} catch (error) {
	failed++
	console.log('FAIL', error.message)
} finally {
	try {
		adb('forward', '--remove', `tcp:${PORT}`)
	} catch {}
	await sleep(1000)
	rmSync(work, { recursive: true, force: true })
}
console.log(failed ? `${failed} failed` : 'all passed')
process.exit(failed ? 1 : 0)
