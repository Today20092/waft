import { getCurrentWebview } from '@tauri-apps/api/webview'
import { useEffect, useRef, useState } from 'react'
import type { SendItem } from '@/core'
import { droppedItems } from '@/lib/browser-files'
import { IS_TAURI } from '@/lib/platform'
import { pathItems } from './useSender'

/**
 * Files and folders dropped anywhere on the window. In the app the webview
 * hands over paths; in a browser the drop carries `File`s.
 * Returns whether something is being dragged over the window.
 */
export function useFileDrop(onItems: (items: SendItem[]) => void): boolean {
	const [dragging, setDragging] = useState(false)
	const latest = useRef(onItems)
	latest.current = onItems

	useEffect(() => {
		if (IS_TAURI) {
			const stop = getCurrentWebview().onDragDropEvent(({ payload }) => {
				if (payload.type === 'drop') {
					setDragging(false)
					if (payload.paths.length) latest.current(pathItems(payload.paths))
				} else setDragging(payload.type !== 'leave')
			})
			return () => {
				stop.then((unlisten) => unlisten())
			}
		}

		const hasFiles = (e: DragEvent) =>
			!!e.dataTransfer?.types.includes('Files')
		// dragenter/leave fire for every child; count them to know when it really left.
		let depth = 0
		const enter = (e: DragEvent) => {
			if (!hasFiles(e)) return
			depth++
			setDragging(true)
		}
		const leave = (e: DragEvent) => {
			if (!hasFiles(e)) return
			depth = Math.max(0, depth - 1)
			if (!depth) setDragging(false)
		}
		const over = (e: DragEvent) => {
			if (hasFiles(e)) e.preventDefault()
		}
		const drop = (e: DragEvent) => {
			if (!hasFiles(e) || !e.dataTransfer) return
			e.preventDefault()
			depth = 0
			setDragging(false)
			void droppedItems(e.dataTransfer).then(
				(items) => items.length && latest.current(items)
			)
		}
		window.addEventListener('dragenter', enter)
		window.addEventListener('dragleave', leave)
		window.addEventListener('dragover', over)
		window.addEventListener('drop', drop)
		return () => {
			window.removeEventListener('dragenter', enter)
			window.removeEventListener('dragleave', leave)
			window.removeEventListener('dragover', over)
			window.removeEventListener('drop', drop)
		}
	}, [])

	return dragging
}
