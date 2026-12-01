import { open } from '@tauri-apps/plugin-dialog'
import { useCallback, useState } from 'react'
import {
	errorMessage,
	type Recipient,
	recipientKey,
	type SendItem,
	type TransferId,
	useClient,
} from '@/core'
import { registerBrowserFiles } from '@/lib/browser-files'
import { baseName } from '@/lib/format'
import { IS_TAURI } from '@/lib/platform'

/** One recipient of the current send: its transfer once started, or why it didn't. */
export type SendAttempt = {
	recipient: Recipient
	transfer?: TransferId
	error?: string
}

/** Paths from the native picker, as items for the core. */
export function pathItems(paths: string[]): SendItem[] {
	// TODO(waft): sizes come from the Platform file source once Transfer imports files.
	return paths.map((path) => ({
		name: baseName(path),
		size: 0,
		source: { kind: 'path', path },
	}))
}

/** Asks the browser for files through a hidden input. */
function pickBrowserFiles(directory: boolean): Promise<SendItem[]> {
	return new Promise((resolve) => {
		const input = document.createElement('input')
		input.type = 'file'
		input.multiple = true
		input.webkitdirectory = directory
		input.addEventListener('change', () =>
			resolve(registerBrowserFiles(input.files ?? []))
		)
		input.addEventListener('cancel', () => resolve([]))
		input.click()
	})
}

/** The selection, the sends started from it, and the link share. */
export function useSender() {
	const client = useClient()
	const [items, setItems] = useState<SendItem[]>([])
	const [attempts, setAttempts] = useState<SendAttempt[] | null>(null)
	const [link, setLink] = useState<SendAttempt | null>(null)

	const pick = useCallback(async (directory: boolean, add: boolean) => {
		let picked: SendItem[]
		if (IS_TAURI) {
			const result = await open({ multiple: !directory, directory })
			picked = pathItems(
				result == null ? [] : Array.isArray(result) ? result : [result]
			)
		} else {
			picked = await pickBrowserFiles(directory)
		}
		if (picked.length)
			setItems((current) => (add ? [...current, ...picked] : picked))
		return picked
	}, [])

	const start = useCallback(
		async (recipient: Recipient): Promise<SendAttempt> => {
			try {
				return { recipient, transfer: await client.send(items, recipient) }
			} catch (error) {
				return { recipient, error: errorMessage(error) }
			}
		},
		[client, items]
	)

	/** Starts one transfer per recipient. Failures stay on their own row. */
	const send = useCallback(
		async (recipients: Recipient[]) => {
			setAttempts(recipients.map((recipient) => ({ recipient })))
			setAttempts(await Promise.all(recipients.map(start)))
		},
		[start]
	)

	const shareLink = useCallback(async () => {
		setLink({ recipient: { kind: 'link' } })
		setLink(await start({ kind: 'link' }))
	}, [start])

	const cancel = useCallback(
		async (which: SendAttempt[]) => {
			await Promise.allSettled(
				which.flatMap((a) =>
					a.transfer ? [client.cancelTransfer(a.transfer)] : []
				)
			)
		},
		[client]
	)

	/** Back to an empty Send screen. */
	const reset = useCallback(() => {
		setItems([])
		setAttempts(null)
		setLink(null)
	}, [])

	return {
		items,
		attempts,
		link,
		pickFiles: (add = false) => pick(false, add),
		pickFolder: (add = false) => pick(true, add),
		/** Adds dropped items to the selection. */
		addItems: (more: SendItem[]) =>
			setItems((current) => [...current, ...more]),
		send,
		shareLink,
		stopLink: async () => {
			if (link) await cancel([link])
			setLink(null)
		},
		cancel: async () => {
			if (attempts) await cancel(attempts)
			setAttempts(null)
		},
		reset,
		keyOf: recipientKey,
	}
}

export type UseSenderReturn = ReturnType<typeof useSender>
