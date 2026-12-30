// Checks on an emulator that Back goes back inside Waft: from a cold start, and after Waft was
// closed with Back or swiped from Recents and opened again in the same process.
//
//     WAFT_TARGET=x86_64 scripts/android-debug.sh build && scripts/android-debug.sh install
//     node scripts/android-back-check.mjs
//
// Needs a debug build. WAFT_DEVICE=<adb serial> picks the emulator (default emulator-5554), so an
// attached phone is left alone. WAFT_DEV=1 drives Waft Dev; use it on Android 17 (#912).
//
// A step that leads up to a Back press can get lost on a slow emulator, or Android can end the
// process: that round then starts again, up to three times. What Back did is final.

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
	// The port belongs to one process, and Android can end that one and start another.
	const connect = () =>
		adb(
			'forward',
			`tcp:${PORT}`,
			`localabstract:webview_devtools_remote_${pid()}`
		)
	connect()
	evaluate = async (expression) => {
		const pages = await fetch(`http://127.0.0.1:${PORT}/json`, {
			// A process that is ending can take the call and never answer.
			signal: AbortSignal.timeout(2000),
		})
			.then((r) => r.json())
			.catch(() => {
				connect()
				return []
			})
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
/** A page opened under a sheet is on the screen once Back closes the sheet there. */
const ready = `!document.querySelector('[role=dialog]') || !!history.state?.waftSheet`

/** The window that takes the keys. A system dialog can, while Waft still counts as in front. */
const focus = () => adb('shell', 'dumpsys window | grep mCurrentFocus || true')

/** Android's dialog over an app that stopped answering (#941). It takes every later key, so those Backs say nothing. */
const frozen = (seen = focus()) =>
	seen.match(/Application Not Responding[^}]*/)?.[0]

/** Where Waft is, for a miss: also which sheet is open and which window takes the keys. */
const state = async () =>
	[
		await where(),
		await evaluate(
			`document.querySelector('[role=dialog]')?.innerText.split('\\n')[0]`
		),
		focus(),
	].join(', ')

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
		// Not "Add a contact": Send has that too, and still shows when the address changes.
		[button('^Add my device$'), '/contacts + sheet'],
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
	// Setup can show later than the wait below on a slow emulator, over another screen. Its key: src/lib/answered.ts.
	await until(() =>
		evaluate(`localStorage.setItem('waft.setupDismissed', '1'), true`)
	)
	// No answer yet is not "no sheet".
	const sheet = async () => {
		const at = await until(where, 30)
		if (!at) throw new Error('the page does not answer')
		return at.endsWith('sheet')
	}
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
	const started = pid()
	for (const trail of TRAILS) {
		if (pid() !== started) throw new Error('Android ended the process')
		if (!inFront()) await open()
		const been = ['/']
		for (const [control, shows] of trail) {
			// Again until the page answers: a slow emulator can lose the call.
			const tap = `!!${control} && (${control}.click(), true)`
			await until(async () => (await where()) === shows || evaluate(tap), 15)
			const there = async () =>
				(await where()) === shows && (await evaluate(ready))
			if (!(await until(there, 15)))
				throw new Error(`no ${shows}, but ${await state()}`)
			// Back closes the sheet, then shows the page under it.
			if (/sheet$/.test(been.at(-1)))
				been.splice(-1, 1, shows.replace(' + sheet', ''))
			been.push(shows)
		}
		while (been.length > 1) {
			const from = been.pop()
			adb('shell', 'input keyevent KEYCODE_BACK')
			const back = await until(async () => (await where()) === been.at(-1), 15)
			const stayed = inFront()
			const dialog = !back && frozen()
			if (dialog) throw new Error(`Back from ${from}: ${dialog}`)
			check(
				`${when}: Back from ${from} to ${been.at(-1)}`,
				back && stayed,
				back && stayed
					? ''
					: `${stayed ? 'at' : 'Waft closed,'} ${await state()}`
			)
			if (!back || !stayed) break
		}
	}
	if (!inFront()) await open()
	adb('shell', 'input keyevent KEYCODE_BACK')
	const left = await windowGone()
	const dialog = !left && frozen()
	if (dialog) throw new Error(`Back on Send: ${dialog}`)
	check(`${when}: Back on Send leaves Waft`, left, left ? '' : await state())
}

/**
 * Waft's last crashes and ends, to say why a page was lost. Filtered on the device: the whole log can
 * be more than execFileSync takes. One crash is a signal and ten frames, so 20 lines keep its cause.
 */
const lastEnds = () =>
	adb(
		'shell',
		`logcat -d -b crash,events | grep -E 'Fatal|FATAL| #0[0-9] |am_(kill|crash|anr|proc_died).*(${PKG}|webview)' | tail -n 20`
	)

/** Runs `prepare` and checks Back, from a fresh start each time the page can't be driven. */
async function round(when, prepare) {
	let why
	for (let i = 1; i <= 3; i++) {
		try {
			adb('shell', `am force-stop ${PKG}`)
			await open()
			await closeSheets()
			await prepare()
			await checkBack(when)
			return
		} catch (error) {
			console.log(
				`note: ${when}, try ${i} could not be driven: ${error.message}`
			)
			why = error.message
			// Final: a fresh start would take the dialog away and hide it. It can be gone since the error saw it.
			const dialog = frozen(why) ?? frozen()
			if (dialog) return check(`${when}: ${dialog}`, false, why)
		}
	}
	check(when, false, `could not be driven: ${why}\n${lastEnds()}`)
}

async function reopenAfterBack() {
	const before = pid()
	adb('shell', 'input keyevent KEYCODE_BACK')
	if (!(await windowGone())) throw new Error('the window did not close')
	await open()
	// Else this is a cold start too, and proves nothing.
	if (pid() !== before) throw new Error('the process ended with its window')
}

/** As a person does: Home, then swipe Waft's card away. */
async function reopenAfterRecents() {
	const before = pid()
	adb('shell', 'input keyevent KEYCODE_HOME')
	const [, task] = activities().match(HIST)
	adb('shell', `am stack remove ${task}`)
	if (!(await windowGone())) throw new Error('the window did not close')
	// With Wake by push no service holds the process, so Android may end it here (docs/android.md),
	// up to seconds later: then it would take the reopened window with it.
	if (await until(() => pid() !== before))
		console.log('note: Android ended the process, so this is a cold start')
	await open()
}

try {
	await round('cold start', () => {})
	await round('reopened after Back', reopenAfterBack)
	await round('reopened after Recents', reopenAfterRecents)
} finally {
	try {
		adb('forward', '--remove', `tcp:${PORT}`)
	} catch {}
}
console.log(failed ? `${failed} failed` : 'all passed')
process.exit(failed ? 1 : 0)
