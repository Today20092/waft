import { useCallback, useEffect, useRef, useState } from 'react'
import { toastManager } from '@/components/ui/toast'
import {
	type ExternalItems,
	errorMessage,
	type OutboxEntry,
	type Recipient,
	recipientKey,
	type SendItem,
	type TransferId,
	useClient,
} from '@/core'
import { useTranslation } from '@/i18n'
import { pickBrowserFiles } from '@/lib/browser-files'
import { IS_TAURI } from '@/lib/platform'

/** One recipient of the current send: its transfer once started (shared by all of them), or why it didn't start. */
export type SendAttempt = {
	recipient: Recipient
	transfer?: TransferId
	error?: string
}

/** The selection, the sends started from it, and the link and code shares. */
export function useSender(onExternal?: () => void) {
	const client = useClient()
	const { t } = useTranslation()
	const [items, setItems] = useState<SendItem[]>([])
	const [attempts, setAttempts] = useState<SendAttempt[] | null>(null)
	const [link, setLink] = useState<SendAttempt | null>(null)
	const [code, setCode] = useState<SendAttempt | null>(null)
	// Read by the external-items listener, which subscribes once.
	const sent = useRef(false)
	sent.current = attempts !== null || link !== null || code !== null
	const external = useRef(onExternal)
	external.current = onExternal

	const pick = useCallback(
		async (kind: 'files' | 'media' | 'folder', add: boolean) => {
			let picked: SendItem[] = []
			try {
				if (kind !== 'folder') picked = await client.pickFiles(kind === 'media')
				else if (!IS_TAURI) picked = await pickBrowserFiles(true)
				else {
					const folder = await client.pickFolder()
					picked = folder ? await client.describePaths([folder]) : []
				}
			} catch (error) {
				toastManager.add({
					title: errorMessage(error),
					type: 'error',
				})
			}
			if (picked.length)
				setItems((current) => (add ? [...current, ...picked] : picked))
			return picked
		},
		[client]
	)

	// Items dropped on the window (in the app) or shared from another app,
	// including a share that launched the app before this listened.
	// After a send, they start a new selection instead of joining the sent one
	// (which keeps going in the background).
	useEffect(() => {
		const add = ({ items: more, to }: ExternalItems) => {
			if (!more.length) return
			const fresh = sent.current
			if (fresh || to) {
				setAttempts(null)
				setLink(null)
				setCode(null)
			}
			// Shared to one of my devices from the share sheet: send it now.
			if (to) {
				setItems(more)
				const recipient: Recipient = { kind: 'contact', id: to }
				setAttempts([{ recipient }])
				client.send(more, [recipient]).then(
					({ transfer }) => {
						if (transfer) return setAttempts([{ recipient, transfer }])
						// Offline: the core queued it in the Outbox.
						setAttempts(null)
						setItems([])
						toastManager.add({
							title: t('sendScreen.queuedOffline'),
							type: 'info',
						})
					},
					(error) => setAttempts([{ recipient, error: errorMessage(error) }])
				)
			} else setItems((current) => (fresh ? more : [...current, ...more]))
			external.current?.()
		}
		const stop = client.onExternalItems(add)
		void client.takeExternalItems().then(add, () => {})
		return stop
	}, [client, t])

	/** A link or code share: the only recipient of its transfer. */
	const start = useCallback(
		async (recipient: Recipient): Promise<SendAttempt> => {
			try {
				const { transfer } = await client.send(items, [recipient])
				return { recipient, transfer: transfer ?? undefined }
			} catch (error) {
				return { recipient, error: errorMessage(error) }
			}
		},
		[client, items]
	)

	/**
	 * Sends to every recipient as one transfer. The core puts offline
	 * contacts in the Outbox instead; their entries are returned.
	 */
	const send = useCallback(
		async (recipients: Recipient[]): Promise<OutboxEntry[]> => {
			setAttempts(recipients.map((recipient) => ({ recipient })))
			try {
				const { transfer, queued } = await client.send(items, recipients)
				const waiting = new Set(queued.map((entry) => entry.contact))
				const now = recipients.filter(
					(r) => r.kind !== 'contact' || !waiting.has(r.id)
				)
				setAttempts(
					transfer && now.length
						? now.map((recipient) => ({ recipient, transfer }))
						: null
				)
				return queued
			} catch (error) {
				const message = errorMessage(error)
				setAttempts(
					recipients.map((recipient) => ({ recipient, error: message }))
				)
				return []
			}
		},
		[client, items]
	)

	// Bumped by Stop and reset, so a share still starting is cancelled, not shown.
	const stops = useRef(0)
	const share = useCallback(
		async (
			recipient: Recipient,
			set: (attempt: SendAttempt | null) => void
		) => {
			const stop = stops.current
			set({ recipient })
			const attempt = await start(recipient)
			if (stop === stops.current) set(attempt)
			else if (attempt.transfer) void client.cancelTransfer(attempt.transfer)
		},
		[client, start]
	)

	const shareLink = useCallback(() => share({ kind: 'link' }, setLink), [share])

	/** Sends by Wormhole code. A code works once, so each call makes a new one. */
	const shareCode = useCallback(
		() => share({ kind: 'wormhole' }, setCode),
		[share]
	)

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
		stops.current++
		setItems([])
		setAttempts(null)
		setLink(null)
		setCode(null)
	}, [])

	return {
		items,
		attempts,
		link,
		code,
		pickFiles: (add = false) => pick('files', add),
		pickMedia: (add = false) => pick('media', add),
		pickFolder: (add = false) => pick('folder', add),
		/** Adds dropped items to the selection. */
		addItems: (more: SendItem[]) =>
			setItems((current) => [...current, ...more]),
		send,
		shareLink,
		shareCode,
		/** Stops the link and code shares. */
		stopLink: async () => {
			stops.current++
			await cancel([link, code].filter((a) => a !== null))
			setLink(null)
			setCode(null)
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
