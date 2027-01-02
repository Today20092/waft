import { useId, useLayoutEffect, useSyncExternalStore } from 'react'

type Sheet = { id: string; question: boolean }

// Every open sheet that isn't inside another, oldest first.
let sheets: Sheet[] = []
const listeners = new Set<() => void>()
const change = (next: Sheet[]) => {
	sheets = next
	for (const listener of listeners) listener()
}
const subscribe = (listener: () => void) => {
	listeners.add(listener)
	return () => void listeners.delete(listener)
}
const inFront = () =>
	(sheets.filter((s) => s.question).at(-1) ?? sheets.at(-1))?.id

/**
 * Whether this open sheet is the one to show. Sheets open from all over the app
 * without knowing of each other, and two modal ones at once hide each other from
 * screen readers and share one Escape (#893). So one shows at a time: a question
 * from the core first, else the newest. The others wait and come back after it.
 */
export function useSheetInFront(open: boolean, question: boolean) {
	const id = useId()
	useLayoutEffect(() => {
		if (!open) return
		change([...sheets, { id, question }])
		return () => change(sheets.filter((s) => s.id !== id))
	}, [open, question, id])
	return useSyncExternalStore(subscribe, inFront) === id
}
