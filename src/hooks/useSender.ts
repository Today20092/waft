import { useCallback, useEffect, useRef, useState } from 'react'
import { toastManager } from '@/components/ui/toast'
import {
	type ExternalItems,
	errorMessage,
	type OutboxEntry,
	type OutboxId,
	type Recipient,
	recipientKey,
	type SendItem,
	type TransferId,
	useClient,
	useCoreEvents,
	useOutbox,
	WaftError,
} from '@/core'
import { useTranslation } from '@/i18n'
import { pickBrowserFiles, releaseBrowserFiles } from '@/lib/browser-files'
import { IS_TAURI } from '@/lib/platform'

/**
 * One recipient of the current send: its transfer once started (shared by all
 * of them), why it didn't start, or, for an offline contact, its Outbox entry
 * (and that entry's own transfer while it delivers).
 */
export type SendAttempt = {
	recipient: Recipient
	transfer?: TransferId
	error?: string
	outbox?: OutboxId
	/** The entry left the Outbox. */
	gone?: boolean
	/** Sent again: how many files were moved or deleted and left out. */
	missing?: number
	/** Sent again, but every file was moved or deleted: pick them again. */
	filesGone?: boolean
}

/** Whether a send failed because every file was moved or deleted. */
export const isFilesGone = (error: unknown) =>
	error instanceof WaftError && error.error.kind === 'filesGone'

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

	// An offline contact's send follows its Outbox entry: a try at delivering
	// is its own transfer, which a failure puts back in the queue. Once the
	// entry goes, its last try (or, for a held send, the transfer the core
	// records under the entry's id) says how it ended. An entry only counts as
	// gone once it was seen: the list can lag the send that queued it.
	const outbox = useOutbox().data
	// A browser holds each picked File in memory until nothing can send it any more (#482).
	useEffect(() => {
		if (IS_TAURI || !outbox) return
		releaseBrowserFiles([...items, ...outbox.flatMap((e) => e.items)])
	}, [items, outbox])
	const seen = useRef(new Set<OutboxId>())
	// Every list the core sends, not just the one rendered: a send delivered
	// fast can queue, deliver and leave between two renders, and its row must
	// still see it went, and by which try.
	const tries = useRef(new Map<OutboxId, TransferId>())
	useCoreEvents((event) => {
		if (event.kind !== 'outbox') return
		for (const e of event.data) {
			seen.current.add(e.id)
			if (e.state.kind === 'delivering')
				tries.current.set(e.id, e.state.transfer)
			else tries.current.delete(e.id)
		}
	})
	// biome-ignore lint/correctness/useExhaustiveDependencies: a send's attempts can arrive after the Outbox already moved on
	useEffect(() => {
		if (!outbox) return
		for (const e of outbox) seen.current.add(e.id)
		setAttempts((current) => {
			let changed = false
			const next = current?.map((a) => {
				if (!a.outbox || a.gone || !seen.current.has(a.outbox)) return a
				const state = outbox.find((e) => e.id === a.outbox)?.state
				// Gone: its last try says how it ended, or for a held send the end
				// the core recorded under the entry's id before it left.
				const follow: SendAttempt = !state
					? {
							...a,
							gone: true,
							transfer: a.transfer ?? tries.current.get(a.outbox) ?? a.outbox,
						}
					: {
							...a,
							transfer:
								state.kind === 'delivering' ? state.transfer : undefined,
						}
				if (follow.transfer === a.transfer && follow.gone === a.gone) return a
				changed = true
				return follow
			})
			return changed ? (next ?? null) : current
		})
	}, [outbox, attempts])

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
					({ transfer, queued }) => {
						if (transfer) return setAttempts([{ recipient, transfer }])
						// Offline: the core queued it in the Outbox. Its row shows the
						// wake and "Hand to…", as a send from this screen does.
						const outbox = queued[0]?.id
						if (outbox) return setAttempts([{ recipient, outbox }])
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
		void client.takeExternalItems().then(
			(shares) => shares.forEach(add),
			() => {}
		)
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
	 * contacts in the Outbox instead; their entries are returned, and their
	 * rows follow those entries.
	 */
	const send = useCallback(
		async (recipients: Recipient[]): Promise<OutboxEntry[]> => {
			setAttempts(recipients.map((recipient) => ({ recipient })))
			try {
				const { transfer, queued } = await client.send(items, recipients)
				const waiting = new Map(
					queued.map((entry) => [entry.contact, entry.id])
				)
				setAttempts(
					transfer || queued.length
						? recipients.map((recipient) => {
								const outbox =
									recipient.kind === 'contact'
										? waiting.get(recipient.id)
										: undefined
								return outbox
									? { recipient, outbox }
									: { recipient, transfer: transfer ?? undefined }
							})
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

	/**
	 * Sends again to one recipient whose leg ended declined or failed; its
	 * row starts over at "Asking…". A send that started goes through its
	 * History row, so files moved since are left out and named.
	 */
	const sendAgain = useCallback(
		async (recipient: Recipient) => {
			const key = recipientKey(recipient)
			const set = (next: SendAttempt) =>
				setAttempts(
					(current) =>
						current?.map((a) =>
							recipientKey(a.recipient) === key ? next : a
						) ?? null
				)
			const before = attempts?.find((a) => recipientKey(a.recipient) === key)
			set({ recipient })
			try {
				const resend = before?.transfer
					? client.resend(before.transfer, [recipient]).catch((error) => {
							// No History row (it never started, or the Outbox had it): send the selection.
							if (error instanceof WaftError && error.error.kind === 'notFound')
								return client.send(items, [recipient])
							throw error
						})
					: client.send(items, [recipient])
				const { transfer, queued, missing } = await resend
				set({
					recipient,
					transfer: transfer ?? undefined,
					outbox: queued[0]?.id,
					missing: missing.length || undefined,
				})
			} catch (error) {
				set({
					recipient,
					error: errorMessage(error),
					filesGone: isFilesGone(error),
				})
			}
		},
		[attempts, client, items]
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
			// An entry a holder already holds is settled: Cancel stops the other
			// recipients, not that copy.
			const held = (id: OutboxId) =>
				outbox?.find((e) => e.id === id)?.state.kind === 'held'
			await Promise.allSettled(
				// An offline contact's send is its Outbox entry: cancelling that also
				// stops its copy to a holder, or its delivery running now.
				which.flatMap((a) =>
					a.outbox
						? held(a.outbox)
							? []
							: [client.cancelOutbox(a.outbox)]
						: a.transfer
							? [client.cancelTransfer(a.transfer)]
							: []
				)
			)
		},
		[client, outbox]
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
		/** Adds pasted text, sent as a text file the receiver can copy (#142). */
		addText: (text: string) =>
			setItems((current) => [
				...current,
				{
					name: 'Text.txt',
					size: new TextEncoder().encode(text).length,
					files: null,
					source: { kind: 'text', text },
				},
			]),
		/** Takes one item out of the selection. */
		removeItem: (index: number) =>
			setItems((current) => current.filter((_, i) => i !== index)),
		send,
		sendAgain,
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
