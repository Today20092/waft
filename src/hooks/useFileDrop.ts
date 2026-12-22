import { getCurrentWebview } from '@tauri-apps/api/webview'
import { useEffect, useRef, useState } from 'react'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, type SendItem } from '@/core'
import { droppedItems } from '@/lib/browser-files'
import { IS_TAURI } from '@/lib/platform'

/**
 * Files and folders dropped anywhere on the window, on every screen: a browser
 * would otherwise leave Waft to open them. There the drop carries `File`s and
 * `onItems` gets them; in the app the shell turns drops into `ExternalItems`
 * (see useSender), so this only tracks the hover.
 * Returns whether something is being dragged over the window.
 */
export function useFileDrop(onItems: (items: SendItem[]) => void): boolean {
	const [dragging, setDragging] = useState(false)
	const latest = useRef(onItems)
	latest.current = onItems

	useEffect(() => {
		if (IS_TAURI) {
			const stop = getCurrentWebview().onDragDropEvent(({ payload }) => {
				// Only `enter` names what is dragged; text or a link has no paths.
				if (payload.type !== 'over')
					setDragging(payload.type === 'enter' && payload.paths.length > 0)
			})
			return () => {
				stop.then((unlisten) => unlisten())
			}
		}

		const hasFiles = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files')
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
				(items) => items.length && latest.current(items),
				(error) =>
					toastManager.add({ title: errorMessage(error), type: 'error' })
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
