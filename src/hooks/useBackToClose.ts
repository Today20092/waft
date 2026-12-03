import { type RefObject, useEffect, useRef } from 'react'

type Closable = { close: () => void }

/** How many sheets deep the current history entry is (0 = none open). */
const depthOf = (state: unknown) =>
	((state as { waftSheet?: number } | null)?.waftSheet ?? 0) as number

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
		let retry: ReturnType<typeof setTimeout> | undefined
		const push = () => {
			depth = depthOf(history.state) + 1
			history.pushState({ ...history.state, waftSheet: depth }, '')
		}
		push()
		const onPop = () => {
			if (depthOf(history.state) >= depth) return
			actions.current?.close()
			// A sheet that refuses to close (busy) keeps its entry for the next back.
			retry = setTimeout(() => openRef.current && push(), 0)
		}
		window.addEventListener('popstate', onPop)
		return () => {
			window.removeEventListener('popstate', onPop)
			clearTimeout(retry)
			// Closed some other way (button, swipe down, Escape): drop our entry,
			// unless the app already navigated on top of it.
			if (depthOf(history.state) === depth) history.back()
		}
	}, [open, actions])
}
