import { type RefObject, useContext, useEffect, useRef } from 'react'
import { UNSAFE_LocationContext as LocationContext } from 'react-router-dom'

type Closable = { close: () => void }

/** How many sheets deep the current history entry is (0 = none open). */
const depthOf = (state: unknown) =>
	((state as { waftSheet?: number } | null)?.waftSheet ?? 0) as number
/** The page the current history entry belongs to; its sheets' entries share it. */
const pageOf = (state: unknown) =>
	(state as { key?: string } | null)?.key ?? 'default'

/** An open sheet's history entry: on which page, and how deep (0 = none yet). */
type Entry = { page: string; depth: number }
const entries = new Set<Entry>()
const here = (entry: Entry) =>
	entry.page === pageOf(history.state) && entry.depth <= depthOf(history.state)

function place(entry: Entry) {
	if (entry.depth && here(entry)) return
	entry.page = pageOf(history.state)
	entry.depth = depthOf(history.state) + 1
	history.pushState({ ...history.state, waftSheet: entry.depth }, '')
}

// A move the app makes itself lands a moment later. A sheet opened in the
// meantime waits for it, or that move would pop the new sheet's entry and close
// it at once (opening one sheet from another).
let settling: Promise<void> | null = null
// The wait ran out, so the next move to land may still be the app's.
let late = false

/** Goes back `steps` entries for the app, not the person: it closes no sheet. */
export function goBack(steps = 1) {
	const done = new Promise<void>((resolve) => {
		const finish = () => {
			window.removeEventListener('popstate', finish)
			clearTimeout(timer)
			if (settling === done) settling = null
			resolve()
		}
		// Some engines drop a back that a later pushState overtakes; don't wait forever.
		const timer = setTimeout(() => {
			late = true
			finish()
		}, 300)
		window.addEventListener('popstate', finish)
	})
	settling = done
	history.go(-steps)
}

/** Runs `go` once a closing sheet's back has landed, or it would undo a
 * navigation made meanwhile. */
export const afterSheets = (go: () => void): void =>
	// Asks again: another sheet's back may have started meanwhile.
	settling ? void settling.then(() => afterSheets(go)) : go()

// The page on the screen.
let shown = 'default'
// A page opened over a sheet leaves the sheet's entry under it. Back to an older
// page lands on that entry first: go on to the page itself.
window.addEventListener('popstate', () => {
	const depth = depthOf(history.state)
	const own = late
	late = false
	if (settling || !depth) return
	const page = pageOf(history.state)
	if (page !== shown) return goBack(depth)
	if (own) return
	// Back on the front sheet's own entry: this undid a page that opened under it
	// but was not on the screen yet. The person saw the sheet, so close it too.
	const open = [...entries].filter((entry) => entry.page === page)
	if (depth === Math.max(...open.map((entry) => entry.depth))) history.back()
})

/**
 * Back (Android's swipe or button, the browser's back) closes the open sheet
 * instead of leaving the screen: an open sheet adds a history entry with the
 * same URL, and going back past it closes the sheet. Sheets opened on top of
 * one another close one per back. When a page opens under them, they add their
 * entries again on top of it, so back still closes them first.
 */
export function useBackToClose(
	open: boolean | undefined,
	actions: RefObject<Closable | null>
) {
	const openRef = useRef(open)
	openRef.current = open

	useEffect(() => {
		if (!open) return
		const entry: Entry = { page: '', depth: 0 }
		let retry: ReturnType<typeof setTimeout> | undefined
		entries.add(entry)
		afterSheets(() => {
			if (entries.has(entry)) place(entry)
		})
		const onPop = () => {
			if (settling || !entry.depth || here(entry)) return
			actions.current?.close()
			// A sheet that refuses to close (busy) keeps its entry for the next back.
			retry = setTimeout(() => openRef.current && place(entry), 0)
		}
		window.addEventListener('popstate', onPop)
		return () => {
			entries.delete(entry)
			window.removeEventListener('popstate', onPop)
			clearTimeout(retry)
			// Closed some other way (button, swipe down, Escape): drop our entry,
			// unless the app already navigated on top of it. A sheet inside this
			// one, closing with it, drops its own first.
			afterSheets(() => {
				if (here(entry) && depthOf(history.state) === entry.depth) goBack()
			})
		}
	}, [open, actions])

	// Read this way because sheets also render without a router, as in tests.
	const page = useContext(LocationContext)?.location?.key
	useEffect(() => {
		// A task later, and only for the page history is on: it moves on before the
		// screen does, and a page opened by a link first replaces its own entry. A
		// sheet's entry added before that would keep the old one, link and all.
		setTimeout(() =>
			afterSheets(() => {
				if (page !== pageOf(history.state)) return
				shown = page
				// All of them, lowest first: whichever sheet's comes first does it.
				for (const entry of [...entries].sort((a, b) => a.depth - b.depth))
					if (entry.depth) place(entry)
			})
		)
	}, [page])
}
