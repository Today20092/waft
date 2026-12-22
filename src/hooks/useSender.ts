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
	useClient,
	useCoreEvents,
	useOutbox,
	useTransfers,
	WaftError,
} from '@/core'
import { useTranslation } from '@/i18n'
import { pickBrowserFiles, releaseBrowserFiles } from '@/lib/browser-files'
import { IS_TAURI } from '@/lib/platform'
import { type Following, OutboxTracker, wasTaken } from '@/lib/send-lifecycle'

/**
 * One recipient of the current send: its transfer once started (shared by all
 * of them), why it didn't start, or, for an offline contact, its Outbox entry
 * (and that entry's own transfer while it delivers).
 */
export type SendAttempt = Following & {
	recipient: Recipient
	error?: string
	/** Sent again: how many files were moved or deleted and left out. */
	missing?: number
	/** Sent again, but the files are gone or changed: pick them again. */
	filesGone?: boolean
}

/** Whether a send failed because its files are gone, or aren't what they were. */
export const isFilesGone = (error: unknown) =>
	error instanceof WaftError &&
	(error.error.kind === 'filesGone' || error.error.kind === 'filesChanged')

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
	// Someone is taking the link or code: that selection is theirs, like a sent one.
	const transfers = useTransfers()
	sent.current =
		attempts !== null ||
		[link, code].some((a) => wasTaken(transfers[a?.transfer ?? '']))
	const external = useRef(onExternal)
	external.current = onExternal

	// An offline contact's send follows its Outbox entry: a try at delivering
	// is its own transfer, which a failure puts back in the queue. Once the
	// entry goes, its last try says how it ended.
	const outbox = useOutbox().data
	// A browser holds each picked File in memory until nothing can send it any more (#482).
	useEffect(() => {
		if (IS_TAURI || !outbox) return
		releaseBrowserFiles([...items, ...outbox.flatMap((e) => e.items)])
	}, [items, outbox])
	// Fed every list the core sends, not just the one rendered (see OutboxTracker).
	const [tracker] = useState(() => new OutboxTracker())
	useCoreEvents((event) => {
		if (event.kind === 'outbox') tracker.observe(event.data)
	})
	// biome-ignore lint/correctness/useExhaustiveDependencies: a send's attempts can arrive after the Outbox already moved on
	useEffect(() => {
		if (!outbox) return
		setAttempts((current) => {
			const next = current?.map((a) => tracker.follow(a, outbox))
			return next?.some((a, i) => a !== current?.[i]) ? next : current
		})
	}, [outbox, attempts])

	// Out of reach after all: the core moved that recipient to the Outbox, so
	// the row follows its entry, not the transfer it left (#584).
	// biome-ignore lint/correctness/useExhaustiveDependencies: a send's attempts can arrive after the core already queued one
	useEffect(() => {
		setAttempts((current) => {
			const next = current?.map((a) => {
				const states = a.transfer ? transfers[a.transfer]?.states : undefined
				const state = states?.[recipientKey(a.recipient)]
				return state?.kind === 'queued' && !a.outbox
					? { ...a, transfer: undefined, outbox: state.entry }
					: a
			})
			return next?.some((a, i) => a !== current?.[i]) ? next : current
		})
	}, [transfers, attempts])

	// Bumped by Stop, reset and a grown selection, so a share still starting is
	// cancelled, not shown.
	const stops = useRef(0)
	/**
	 * Adds to the selection. A link or code made before serves only what it
	 * started with: it stays live, and the next one has everything.
	 */
	const append = useCallback((more: SendItem[]) => {
		stops.current++
		setLink(null)
		setCode(null)
		setItems((current) => [...current, ...more])
	}, [])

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
			if (picked.length) {
				if (add) append(picked)
				else setItems(picked)
			}
			return picked
		},
		[client, append]
	)

	// Items dropped on the window or shared from another app.
	// After a send, they start a new selection instead of joining the sent one
	// (which keeps going in the background).
	const receive = useCallback(
		({ items: more, to, unreadable }: ExternalItems) => {
			if (unreadable)
				toastManager.add({
					title: t('sendScreen.unreadable', { count: unreadable }),
					type: 'error',
				})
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
			} else if (fresh) setItems(more)
			else append(more)
			external.current?.()
		},
		[client, t, append]
	)
	// Includes a share that launched the app before this listened.
	useEffect(() => {
		const stop = client.onExternalItems(receive)
		void client.takeExternalItems().then(
			(shares) => shares.forEach(receive),
			() => {}
		)
		return stop
	}, [client, receive])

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
			setStopping(false)
			const before = attempts?.find((a) => recipientKey(a.recipient) === key)
			set({ recipient })
			try {
				const row = before?.transfer ?? before?.outbox
				const resend = row
					? client.resend(row, [recipient]).catch((error) => {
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
				// Still the same send: the next try goes through its row too.
				set({
					...before,
					recipient,
					missing: undefined,
					error: errorMessage(error),
					filesGone: isFilesGone(error),
				})
			}
		},
		[attempts, client, items]
	)

	/** Retry failed for these recipients of the send whose History row is `id`.
	 * The core starts at most one attempt for each; one it didn't start keeps
	 * its row as it was. */
	const retryFailed = useCallback(
		async (id: string, to: Recipient[]) => {
			const keys = new Set(to.map(recipientKey))
			const before = attempts ?? []
			const set = (next: (a: SendAttempt) => SendAttempt) =>
				setAttempts(
					(current) =>
						current?.map((a) =>
							keys.has(recipientKey(a.recipient)) ? next(a) : a
						) ?? null
				)
			const was = (a: SendAttempt) =>
				before.find(
					(b) => recipientKey(b.recipient) === recipientKey(a.recipient)
				)
			setStopping(false)
			set(({ recipient }) => ({ recipient }))
			try {
				const started = await client.retryFailed(id, to)
				set((a) => {
					const mine = started.find(
						(r) => recipientKey(r.to) === recipientKey(a.recipient)
					)
					if (!mine) return was(a) ?? a
					return {
						recipient: a.recipient,
						transfer: mine.transfer ?? undefined,
						outbox: mine.entry ?? undefined,
					}
				})
			} catch (error) {
				set((a) => ({
					...(was(a) ?? a),
					missing: undefined,
					error: errorMessage(error),
					filesGone: isFilesGone(error),
				}))
			}
		},
		[attempts, client]
	)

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
			return Promise.allSettled(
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

	// Cancel was pressed, and the rows stay until the core says how each one
	// ended: a save that was done by then still counts (#587).
	const [stopping, setStopping] = useState(false)
	const asked = useRef(new Set<string>())
	useEffect(() => {
		if (!stopping) return asked.current.clear()
		if (!attempts) return setStopping(false)
		const outcome = (a: SendAttempt) =>
			a.transfer ? transfers[a.transfer]?.outcome : undefined
		const held = (a: SendAttempt) =>
			outbox?.find((e) => e.id === a.outbox)?.state.kind === 'held'
		const over = (a: SendAttempt) =>
			!!a.error ||
			!!outcome(a) ||
			held(a) ||
			(a.gone && !transfers[a.transfer ?? ''])
		if (attempts.every(over)) {
			setStopping(false)
			// Every row says cancelled: back to the selection, to change or send again.
			const cancelled = (a: SendAttempt) => {
				const result =
					transfers[a.transfer ?? '']?.results[recipientKey(a.recipient)]
				return !a.error && (!result || result.delivery === 'cancelled')
			}
			if (!attempts.every(cancelled)) return
			toastManager.add({ title: t('outcome.cancelled'), type: 'info' })
			return setAttempts(null)
		}
		// One still being prepared has nothing to cancel yet: it is when it starts.
		const fresh = attempts.filter((a) => {
			const id = a.outbox ?? a.transfer
			return id && !over(a) && !asked.current.has(id)
		})
		if (!fresh.length) return
		for (const a of fresh) asked.current.add(a.outbox ?? a.transfer ?? '')
		void cancel(fresh).then((answers) => {
			// Refused: Cancel can be pressed again.
			if (answers.some((a) => a.status === 'rejected')) setStopping(false)
		})
	}, [stopping, attempts, transfers, outbox, cancel, t])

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
		addItems: append,
		/** Takes items dropped on the window or shared from another app. */
		receive,
		/** Adds pasted text, sent as a text file the receiver can copy (#142). */
		addText: (text: string) =>
			append([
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
		retryFailed,
		shareLink,
		shareCode,
		/** Stops the link share but keeps it, so its result still shows. */
		endLink: () => cancel(link ? [link] : []),
		/** Stops the link and code shares. */
		stopLink: async () => {
			stops.current++
			await cancel([link, code].filter((a) => a !== null))
			setLink(null)
			setCode(null)
		},
		/** Stops every send under way. */
		cancel: () => setStopping(true),
		/** Cancel was pressed, and how it ended isn't known yet. */
		stopping,
		reset,
		keyOf: recipientKey,
	}
}

export type UseSenderReturn = ReturnType<typeof useSender>
