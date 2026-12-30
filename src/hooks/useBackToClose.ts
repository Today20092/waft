import { type RefObject, useEffect, useRef } from 'react'

type Closable = { close: () => void }

/** How many sheets deep the current history entry is (0 = none open). */
const depthOf = (state: unknown) =>
	((state as { waftSheet?: number } | null)?.waftSheet ?? 0) as number

// A closing sheet's `history.back()` lands a moment later. A sheet opened in
// the meantime waits for it, or that back would pop the new sheet's entry and
// close it at once (opening one sheet from another).
let settling: Promise<void> | null = null

function goBack() {
	const done = new Promise<void>((resolve) => {
		const finish = () => {
			window.removeEventListener('popstate', finish)
			clearTimeout(timer)
			if (settling === done) settling = null
			resolve()
		}
		// Some engines drop a back that a later pushState overtakes; don't wait forever.
		const timer = setTimeout(finish, 300)
		window.addEventListener('popstate', finish)
	})
	settling = done
	history.back()
}

/** Runs `go` once a closing sheet's back has landed, or it would undo a
 * navigation made meanwhile. */
export const afterSheets = (go: () => void): void =>
	// Asks again: another sheet's back may have started meanwhile.
	settling ? void settling.then(() => afterSheets(go)) : go()

/**
 * Back (Android's swipe or button, the browser's back) closes the open sheet
 * instead of leaving the screen: an open sheet adds a history entry with the
 * same URL, and going back past it closes the sheet. Sheets opened on top of
 * one another close one per back.
 */
export function useBackToClose(
	open: boolean | undefined,
	actions: RefObject<Closable | null>
) {
	const openRef = useRef(open)
	openRef.current = open

	useEffect(() => {
		if (!open) return
		let depth = 0
		let closed = false
		let retry: ReturnType<typeof setTimeout> | undefined
		const push = () => {
			if (closed) return
			depth = depthOf(history.state) + 1
			history.pushState({ ...history.state, waftSheet: depth }, '')
		}
		afterSheets(push)
		const onPop = () => {
			if (depth === 0 || depthOf(history.state) >= depth) return
			actions.current?.close()
			// A sheet that refuses to close (busy) keeps its entry for the next back.
			retry = setTimeout(() => openRef.current && push(), 0)
		}
		window.addEventListener('popstate', onPop)
		return () => {
			closed = true
			window.removeEventListener('popstate', onPop)
			clearTimeout(retry)
			// Closed some other way (button, swipe down, Escape): drop our entry,
			// unless the app already navigated on top of it. A sheet inside this
			// one, closing with it, drops its own first.
			afterSheets(() => {
				if (depth > 0 && depthOf(history.state) === depth) goBack()
			})
		}
	}, [open, actions])
}
