import { getCurrentWebview } from '@tauri-apps/api/webview'
import {
	type RefObject,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from 'react'
import { useClient } from '@/core'

/** The people of the panel carry their contact id here. */
const personAt = (x: number, y: number) =>
	document
		.elementFromPoint(x, y)
		?.closest<HTMLElement>('[data-to]')
		?.getAttribute('data-to') ?? null

/**
 * The window around the Mac's menu bar panel: it keeps the height of its
 * content, and says when it opened and who files are dragged over.
 */
export function usePanelWindow(
	content: RefObject<HTMLElement | null>,
	onDrop: (to: string, paths: string[]) => void
) {
	const client = useClient()
	const [openedAt, setOpenedAt] = useState(() => Date.now())
	const [dropping, setDropping] = useState<{ to: string | null } | null>(null)
	const drop = useRef(onDrop)
	drop.current = onDrop

	// After every render, not from a ResizeObserver: a hidden window observes
	// nothing, and stays hidden until it knows its height.
	const height = useRef(0)
	useLayoutEffect(() => {
		const now = content.current?.offsetHeight
		if (!now || now === height.current) return
		height.current = now
		client.panel({ kind: 'resize', height: now }).catch(reportError)
	})

	useEffect(() => {
		const opened = () => {
			if (document.visibilityState === 'visible') setOpenedAt(Date.now())
		}
		document.addEventListener('visibilitychange', opened)
		return () => document.removeEventListener('visibilitychange', opened)
	}, [])

	useEffect(() => {
		const stop = getCurrentWebview().onDragDropEvent(({ payload }) => {
			if (payload.type === 'leave') return setDropping(null)
			// Tauri calls this physical, but on a Mac it is CSS pixels already.
			const { x, y } = payload.position
			const to = personAt(x, y)
			if (payload.type !== 'drop') return setDropping({ to })
			setDropping(null)
			if (to) drop.current(to, payload.paths)
		})
		return () => {
			stop.then((unlisten) => unlisten())
		}
	}, [])

	return { openedAt, dropping }
}
