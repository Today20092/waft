// Checks on an emulator that Back goes back inside Waft: from a cold start, and after Waft was
// closed with Back or swiped from Recents and opened again in the same process.
//
//     WAFT_TARGET=x86_64 scripts/android-debug.sh build && scripts/android-debug.sh install
//     node scripts/android-back-check.mjs
//
// Needs a debug build. WAFT_DEVICE=<adb serial> picks the emulator (default emulator-5554), so an
// attached phone is left alone. WAFT_DEV=1 drives Waft Dev; use it on Android 17 (#912).

import { execFileSync } from 'node:child_process'
import { setTimeout as sleep } from 'node:timers/promises'

const PORT = 9552
const PKG = `app.usewaft.android${process.env.WAFT_DEV ? '.dev' : ''}`
const device = process.env.WAFT_DEVICE ?? 'emulator-5554'
const adb = (...args) =>
	execFileSync('adb', ['-s', device, ...args], { encoding: 'utf8' }).trim()

/** Polls until `test` gives something, or null after `seconds`. */
async function until(test, seconds = 5) {
	for (const end = Date.now() + seconds * 1000; ; await sleep(100)) {
		const found = await test()
		if (found || Date.now() > end) return found || null
	}
}

const activities = () => adb('shell', 'dumpsys activity activities')
const inFront = () =>
	new RegExp(`topResumedActivity=.* ${PKG}/`).test(activities())
/** Waft's window, and its task's number. */
const HIST = new RegExp(
	`Hist +#\\d+: ActivityRecord\\{\\S+ \\S+ ${PKG}/\\S+ t(\\d+)`
)
const pid = () => adb('shell', `pidof ${PKG} || true`)

/** The app's page, over the debugging port a debug build opens. */
let evaluate
async function open() {
	adb('shell', `am start -W -n ${PKG}/app.usewaft.android.MainActivity`)
	adb(
		'forward',
		`tcp:${PORT}`,
		`localabstract:webview_devtools_remote_${pid()}`
	)
	evaluate = async (expression) => {
		const pages = await fetch(`http://127.0.0.1:${PORT}/json`).then(
			(r) => r.json(),
			() => []
		)
		// Newest first; a closed window's page can linger for a moment.
		const page = pages.find((p) => p.type === 'page' && /tauri/.test(p.url))
		if (!page) return
		const socket = new WebSocket(page.webSocketDebuggerUrl)
		try {
			return await new Promise((done) => {
				// A window that is closing takes the call and never answers.
				setTimeout(done, 2000)
				socket.onerror = socket.onclose = () => done(undefined)
				socket.onmessage = ({ data }) =>
					done(JSON.parse(data).result?.result?.value)
				socket.onopen = () =>
					socket.send(
						JSON.stringify({
							id: 1,
							method: 'Runtime.evaluate',
							// Android's Back skips pages opened without a tap.
							params: { expression, returnByValue: true, userGesture: true },
						})
					)
			})
		} finally {
			socket.close()
		}
	}
	const ready = await until(
		() => evaluate(`document.visibilityState === 'visible' && !!${NAV}`),
		60
	)
	if (!ready) throw new Error('no page to drive: is this a debug build?')
}

const NAV = `document.querySelector('nav a[href="/history"]')`
const where = () =>
	evaluate(
		`location.pathname + (document.querySelector('[role=dialog]') ? ' + sheet' : '')`
	)

const link = (path) => `document.querySelector('nav a[href="${path}"]')`
const button = (text) =>
	`[...document.querySelectorAll('button')].find((b) => /${text}/.test(b.ariaLabel || b.innerText))`
// In a folded part of Settings, where innerText is empty.
const feedback = `[...document.querySelectorAll('button')].find((b) => /^Send feedback/.test(b.textContent))`
/** Ways into the app from Send: what to tap, and what then shows. */
const TRAILS = [
	[[link('/history'), '/history']],
	[[link('/receive'), '/receive']],
	[[button('^Text$'), '/ + sheet']],
	[
		[link('/contacts'), '/contacts'],
		[button('^Add a contact$'), '/contacts + sheet'],
	],
	[
		[button('^Settings$'), '/settings'],
		[button('^App access'), '/settings/apps'],
	],
	// A page opened under a sheet, as a tapped notification does (#925).
	[
		[button('^Settings$'), '/settings'],
		[feedback, '/settings + sheet'],
		[link('/history'), '/history + sheet'],
	],
]

/** A first launch asks questions, one sheet after another. Back closes each. */
async function closeSheets() {
	const sheet = async () => (await where())?.endsWith('sheet')
	for (let i = 0; i < 4 && (await until(sheet, 4)); i++) {
		adb('shell', 'input keyevent KEYCODE_BACK')
		await until(async () => !(await sheet()))
	}
}

let failed = 0
function check(what, ok, detail = '') {
	if (!ok) failed++
	console.log(ok ? 'ok  ' : 'FAIL', what, ok ? '' : detail)
}

/** Reopened before that, the old page and the new one both answer. */
const windowGone = () => until(() => !HIST.test(activities()), 15)

/** Follows each trail in, then goes Back along it, and at last out of Waft. */
async function checkBack(when) {
	for (const trail of TRAILS) {
		if (!inFront()) await open()
		const been = ['/']
		for (const [control, shows] of trail) {
			// Again until the page answers: a slow emulator can lose the call.
			const tap = `!!${control} && (${control}.click(), true)`
			await until(async () => (await where()) === shows || evaluate(tap), 15)
			if (!(await until(async () => (await where()) === shows, 15)))
				throw new Error(`${when}: no ${shows}, but ${await where()}`)
			// Back closes the sheet, then shows the page under it.
			if (/sheet$/.test(been.at(-1)))
				been.splice(-1, 1, shows.replace(' + sheet', ''))
			been.push(shows)
		}
		while (been.length > 1) {
			const from = been.pop()
			adb('shell', 'input keyevent KEYCODE_BACK')
			const back = await until(async () => (await where()) === been.at(-1))
			const stayed = inFront()
			check(
				`${when}: Back from ${from} to ${been.at(-1)}`,
				back && stayed,
				stayed ? `at ${await where()}` : 'Waft closed'
			)
			if (!back || !stayed) break
		}
	}
	if (!inFront()) await open()
	adb('shell', 'input keyevent KEYCODE_BACK')
	check(`${when}: Back on Send leaves Waft`, await windowGone())
}

/** As a person does: Home, then swipe Waft's card away. */
function swipeAway() {
	adb('shell', 'input keyevent KEYCODE_HOME')
	const [, task] = activities().match(HIST)
	adb('shell', `am stack remove ${task}`)
}

try {
	adb('shell', `am force-stop ${PKG}`)
	await open()
	await closeSheets()
	const first = pid()
	await checkBack('cold start')
	await open()
	// Else the next round is a cold start too, and proves nothing.
	check('the process outlived its window', pid() === first, 'a cold start')
	await checkBack('reopened after Back')
	await open()
	swipeAway()
	check('a swipe in Recents closes the window', await windowGone())
	await open()
	// With Wake by push no service holds the process, so Android may end it here (docs/android.md).
	if (pid() !== first)
		console.log('note: Android ended the process, so this is a cold start')
	await checkBack('reopened after Recents')
} catch (error) {
	failed++
	console.log('FAIL', error.message)
} finally {
	try {
		adb('forward', '--remove', `tcp:${PORT}`)
	} catch {}
}
console.log(failed ? `${failed} failed` : 'all passed')
process.exit(failed ? 1 : 0)
