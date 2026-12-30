import {
	FileIcon,
	FolderSimpleIcon,
	type Icon,
	ImageIcon,
	KeyIcon,
	LinkIcon,
} from '@phosphor-icons/react'
import { AnimatePresence, motion } from 'motion/react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { TextMorph } from '@/components/motion/text-morph'
import { AddContactSheet } from '@/components/sections/AddContactSheet'
import { BrowserLinkNotes } from '@/components/sections/BrowserLinkNotes'
import { BrowserRelayNote } from '@/components/sections/BrowserRelayNote'
import { ConfirmSheet } from '@/components/sections/ConfirmSheet'
import {
	ContactFace,
	type Contact as Face,
} from '@/components/sections/ContactFace'
import { DropTarget } from '@/components/sections/DropTarget'
import { FaceRow } from '@/components/sections/FaceRow'
import { ReportThis } from '@/components/sections/FeedbackSheet'
import { HandButton, handHint } from '@/components/sections/HandToHolder'
import { OpenAtLoginCard } from '@/components/sections/OpenAtLoginCard'
import {
	type Recipient as ProgressRow,
	RecipientProgress,
} from '@/components/sections/RecipientProgress'
import { RelayHint } from '@/components/sections/RelayHint'
import { Segmented } from '@/components/sections/Segmented'
import { type Item, SelectionCard } from '@/components/sections/SelectionCard'
import { ShareCode, ShareLink } from '@/components/sections/ShareLink'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { TextSheet } from '@/components/sections/TextSheet'
import { UndoSend } from '@/components/sections/UndoSend'
import { Waiting } from '@/components/sections/Waiting'
import { useSenderContext } from '@/components/sender/SenderProvider'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { toastManager } from '@/components/ui/toast'
import {
	type Contact,
	type CoreError,
	type Delivery,
	describeError,
	type HandOver,
	type OutboxEntry,
	type Recipient,
	type RecipientResult,
	type SendItem,
	useContacts,
	useHistory,
	useNearby,
	useOutbox,
	useTransfers,
} from '@/core'
import { useDeliveryCheck } from '@/hooks/useDeliveryCheck'
import type { SendAttempt } from '@/hooks/useSender'
import { useShare } from '@/hooks/useShare'
import { useTranslation } from '@/i18n'
import { deliveryText, outcomeParts, outcomeTone } from '@/i18n/outcome'
import { isAppLink } from '@/lib/app-link'
import {
	allMoved,
	asksBeforeStop,
	fileAt,
	formatFileSize,
	nearbyAppName,
	percent,
	pickId,
	requestLinkName,
	routeStatus,
	toFace,
} from '@/lib/format'
import { spring } from '@/lib/motion'
import { inSendOrder, onePerPerson } from '@/lib/people'
import { IS_TAURI, IS_WEB } from '@/lib/platform'
import { isRetrying, mayCopy } from '@/lib/recovery'
import {
	handOverStatus,
	idleDesktop,
	outboxRoute,
	outboxRow,
	waitingStatus,
} from '@/lib/send-lifecycle'
import { cn } from '@/lib/utils'

const UNDO_SECONDS = 5

/** A long name shortened, so a button that names two people shows both. */
const clip = (name: string) =>
	name.length > 11 ? `${name.slice(0, 10).trimEnd()}…` : name

const isLinkExpired = (error: CoreError | string | undefined) =>
	typeof error === 'object' && error.kind === 'linkExpired'
const isNoAnswer = (error: CoreError | string | undefined) =>
	typeof error === 'object' && error.kind === 'noAnswer'

/** A row, and what its recipient got once the core says. */
type Row = ProgressRow & { result?: RecipientResult }

/** What a row with no result of its own counts as: it never started, or its
 * Outbox entry holds the answer. */
const settledAs: Partial<Record<NonNullable<Row['stage']>, Delivery>> = {
	failed: 'failed',
	declined: 'cancelled',
	offline: 'queued',
	held: 'held',
}

const IMAGE = /\.(jpe?g|png|gif|webp|heic|heif|avif)$/i
const VIDEO = /\.(mp4|mov|mkv|avi|webm|m4v)$/i

function toItem(
	item: SendItem,
	t: ReturnType<typeof useTranslation>['t']
): Item {
	const { name, files } = item
	const size = formatFileSize(item.size)
	// Pasted text shows its words, not the file that carries them.
	if (item.source.kind === 'text')
		return { name: item.source.text.slice(0, 80), size, kind: 'file' }
	if (files != null)
		return {
			name,
			size,
			kind: 'folder',
			detail: t('incomingRequest.files', { count: files }),
		}
	return {
		name,
		size,
		kind: IMAGE.test(name) ? 'image' : VIDEO.test(name) ? 'video' : 'file',
	}
}

/** A contact, a nearby device, or a request link's maker. */
interface Target {
	id: string
	name: string
	face: Face
	contact?: Contact
	/** The request link (#140) that reaches them. */
	request?: string
	/** Every device this row sends to: a person's paired devices (#129). */
	ids: string[]
}

export function SendPage() {
	const { t } = useTranslation()
	const navigate = useNavigate()
	// The app-wide sender, so a send keeps going while you visit other screens.
	const sender = useSenderContext()
	const delivery = useDeliveryCheck()
	const { data: records, error: noRecords } = useHistory()
	// Someone who may have some of it: says so before everything goes again.
	const [copies, setCopies] = useState<{ to: Recipient; name: string }>()
	const { items, attempts, link, code } = sender
	const transfers = useTransfers()
	const share = useShare()
	const outbox = useOutbox().data ?? []

	const allContacts = useContacts().data
	// History says who is sent to most: without it, the faces would swap places.
	const loaded = !!allContacts && (!!records || !!noRecords)
	const devices = useMemo(
		() => (loaded ? inSendOrder(allContacts, records) : []),
		[loaded, allContacts, records]
	)
	// "Send to <contact>" arrives with that contact's id in route state;
	// "Pick again" from History with the ids it was sent to, files picked;
	// a request link with the link.
	const location = useLocation()
	const routeState = location.state as {
		sendTo?: string | string[]
		request?: string
	} | null
	const sendTo = routeState?.sendTo
	// Kept once taken: the route state is cleared so Back doesn't bring it again.
	const [request, setRequest] = useState<string>()
	// A nearby phone can receive a file without pairing.
	const nearby = useNearby().data
	const targets = useMemo<Target[]>(() => {
		// Sending with a request link: only the person who asked, so
		// someone without Waft has nothing else to pick by mistake.
		if (request) {
			const name = isAppLink(request)
				? t('nearby.app')
				: (requestLinkName(request) ?? t('sendScreen.requester'))
			return [
				{
					id: request,
					name,
					face: { id: request, name },
					request,
					ids: [request],
				},
			]
		}
		return [
			// A person shows once: the send asks on each of their devices online
			// (#309), so it's addressed to one that is, if any.
			...onePerPerson(devices).map(({ to, devices: theirs }) => {
				const face = toFace(to)
				return {
					id: to.id,
					name: to.name,
					face:
						theirs.length > 1
							? {
									...face,
									device: t('devices.count', { count: theirs.length }),
								}
							: face,
					contact: to,
					ids: theirs.map((d) => d.id),
				}
			}),
			...(nearby ?? []).map((d) => ({
				id: d.id,
				name: d.name,
				ids: [d.id],
				face: {
					id: d.id,
					name: d.name,
					device: nearbyAppName(d) ?? t('nearby.unpaired'),
					presence: 'online' as const,
				},
			})),
		]
	}, [devices, nearby, request, t])
	const byId = (id: string) => targets.find((d) => d.ids.includes(id))
	/** The row an id from elsewhere (History, a contact) belongs to. */
	const rowIds = (ids: string[]) => [
		...new Set(ids.map((id) => byId(id)?.id ?? id)),
	]

	const [picked, setPicked] = useState<string[]>(() =>
		sendTo && items.length ? rowIds([sendTo].flat()) : []
	)
	// A person's row takes the id of whichever of their devices is online now.
	const pickedRows = rowIds(picked)
	const [linkOpen, setLinkOpen] = useState(false)
	const [textOpen, setTextOpen] = useState(false)
	const [adding, setAdding] = useState(false)
	const [stopOpen, setStopOpen] = useState(false)
	const [turnOnFailed, setTurnOnFailed] = useState('')
	const [shareTab, setShareTab] = useState<'link' | 'code'>('link')
	const [faceFirst, setFaceFirst] = useState<string | null>(() =>
		typeof sendTo === 'string' && !items.length ? sendTo : null
	)
	// A request link may open while this screen is up: aim at its maker.
	const asked = routeState?.request
	// biome-ignore lint/correctness/useExhaustiveDependencies: runs once per link opened
	useEffect(() => {
		if (!asked) return
		setRequest(asked)
		setPicked([asked])
		if (!items.length) setFaceFirst(asked)
		navigate(location.pathname, { replace: true, state: null })
	}, [asked])
	const [undo, setUndo] = useState<{ id: string; left: number } | null>(null)
	const linkNext = useRef(false)

	const send = async (ids: string[]) => {
		if (!ids.length || !items.length) return
		const chosen = ids.map(byId).filter((d): d is Target => !!d)
		// Offline contacts come back queued: their rows say what the Outbox does.
		await sender.send(
			chosen.map((d) =>
				d.request
					? ({ kind: 'request', link: d.request } as const)
					: d.contact
						? ({ kind: 'contact', id: d.id } as const)
						: ({ kind: 'nearby', deviceId: d.id } as const)
			)
		)
	}

	// A share is its own send: whoever was picked for the files before it, or is
	// counting down to get them, doesn't get this one.
	const seen = useRef(sender.turn)
	// biome-ignore lint/correctness/useExhaustiveDependencies: runs once per selection
	useEffect(() => {
		if (seen.current === sender.turn) return
		seen.current = sender.turn
		linkNext.current = false
		setPicked(request ? [request] : [])
		setUndo(null)
		setAdding(false)
	}, [sender.turn])

	// Face-first: picking files after a face sends after a short Undo window.
	// biome-ignore lint/correctness/useExhaustiveDependencies: re-running per render would reset the timer
	useEffect(() => {
		if (!undo) return
		if (undo.left <= 0) {
			setUndo(null)
			void send([undo.id])
			return
		}
		const timer = setTimeout(
			() => setUndo((u) => u && { ...u, left: u.left - 1 }),
			1000
		)
		return () => clearTimeout(timer)
	}, [undo])

	const pickFor = async (id: string, browse: () => Promise<SendItem[]>) => {
		if (!(await browse()).length) return
		setFaceFirst(null)
		setPicked([id])
		setUndo({ id, left: UNDO_SECONDS })
	}

	const onFace = (d: Target) => {
		// Offline devices can be picked too: their send waits in the Outbox.
		if (!d) return
		if (!items.length) return setFaceFirst(d.id)
		setPicked((p) => {
			const now = rowIds(p)
			return now.includes(d.id) ? now.filter((x) => x !== d.id) : [...now, d.id]
		})
	}

	const finish = () => {
		sender.reset()
		setPicked([])
		setLinkOpen(false)
		// A stop sheet the send outran mustn't open on the next one.
		setStopOpen(false)
	}

	// A live link or code still serves the old selection: stop it when the selection changes.
	const stopShares = () => {
		if (link || code) void sender.stopLink()
	}

	// Undo after a new selection would mix the old files into it, so a new one retires the toast.
	const cleared = useRef<{ id: string; left: SendItem[] } | null>(null)
	useEffect(() => {
		if (!cleared.current || items === cleared.current.left) return
		toastManager.close(cleared.current.id)
		cleared.current = null
	}, [items])

	// Files dropped while a sheet is open: one that asked for them has them, and
	// a link made before doesn't, so either sheet gives way to the selection.
	// biome-ignore lint/correctness/useExhaustiveDependencies: runs when files arrive
	useEffect(() => {
		if (!items.length || !faceFirst) return
		setPicked([faceFirst])
		setFaceFirst(null)
	}, [items])
	const sharing = !!link || !!code
	useEffect(() => {
		if (!sharing) setLinkOpen(false)
	}, [sharing])

	/** Empties the selection, with a toast to bring it back. */
	const clear = () => {
		const before = { items, picked, left: sender.aside }
		stopShares()
		setUndo(null)
		finish()
		const id = toastManager.add({
			title: t('sendScreen.cleared'),
			actionProps: {
				children: t('sendScreen.undoClear'),
				onClick: () => {
					if (cleared.current?.id !== id) return
					cleared.current = null
					toastManager.close(id)
					sender.begin(before.items)
					setPicked(before.picked)
				},
			},
		})
		cleared.current = { id, left: before.left }
		requestAnimationFrame(() =>
			document
				.querySelector<HTMLElement>('[data-pick-files], [data-edit-files]')
				?.focus()
		)
	}

	/** Takes one item out; the last one out clears the screen like Clear. */
	const remove = (index: number) => {
		if (items.length === 1) return clear()
		stopShares()
		sender.removeItem(index)
	}

	/** The files were moved or deleted: a new selection, for the same people. */
	const pickAgain = async (to: Recipient[]) => {
		finish()
		if ((await sender.pickFiles()).length) setPicked(rowIds(to.map(pickId)))
	}

	/** Shows a share tab, starting its share the first time. */
	const showShare = async (tab: 'link' | 'code') => {
		setShareTab(tab)
		if (tab === 'link' && !link) await sender.shareLink()
		if (tab === 'code' && !code) await sender.shareCode()
	}

	const openLink = async () => {
		setLinkOpen(true)
		await showShare(shareTab)
	}

	// "Send with a link" from the empty screen: the link opens once the picked files land.
	// biome-ignore lint/correctness/useExhaustiveDependencies: runs when the picked files land, with this render's sender
	useEffect(() => {
		if (!linkNext.current || !items.length) return
		linkNext.current = false
		setLinkOpen(true)
		void showShare('link')
	}, [items])
	const linkFirst = async () => {
		linkNext.current = true
		if (!(await sender.pickFiles()).length) linkNext.current = false
	}

	const mine = targets.filter((d) => d.contact?.kind === 'myDevice')
	const people = targets.filter((d) => d.contact?.kind !== 'myDevice')

	const linkTransfer = link?.transfer ? transfers[link.transfer] : undefined
	// Refused at once, or failed later, such as with no relay to make a link through.
	const linkFailure =
		link?.error ??
		(linkTransfer?.outcome?.kind === 'failed'
			? linkTransfer.outcome.error
			: undefined)
	const linkError = linkFailure && (
		<StatusNotice
			tone="error"
			title={t('sendScreen.linkFailed')}
			action={
				<ReportThis
					what="send"
					error={linkFailure}
					onOpen={() => setLinkOpen(false)}
				/>
			}
		>
			{typeof linkFailure === 'string'
				? linkFailure
				: describeError(linkFailure)}
		</StatusNotice>
	)
	const codeTransfer = code?.transfer ? transfers[code.transfer] : undefined
	const codeOutcome = codeTransfer?.outcome
	const codeError =
		code?.error ??
		(codeOutcome?.kind === 'failed'
			? codeOutcome.error.kind === 'wrongCode'
				? t('sendScreen.codeWrong')
				: describeError(codeOutcome.error)
			: codeOutcome?.kind === 'declined'
				? t('sendScreen.codeDeclined')
				: codeOutcome && codeOutcome.kind !== 'completed'
					? outcomeParts(Object.values(codeTransfer.results)).join(' · ')
					: undefined)
	const codeFailure =
		code?.error ??
		(codeOutcome?.kind === 'failed' ? codeOutcome.error : undefined)
	// Someone typed the code: follow it. An empty file moves no bytes.
	const codeState = codeTransfer?.states.wormhole?.kind
	// A link reports no bytes: the served request says it was downloaded.
	const served = linkTransfer?.results.link?.delivery === 'served'
	const shared =
		codeTransfer &&
		(codeTransfer.done > 0 ||
			codeState === 'transferring' ||
			codeOutcome?.kind === 'completed')
			? {
					transfer: codeTransfer,
					title: t('sendScreen.codeTitle'),
					who: t('sendScreen.someoneWithCode'),
				}
			: linkTransfer && served
				? {
						transfer: linkTransfer,
						title: t('sendScreen.linkTitle'),
						who: t('sendScreen.someoneWithLink'),
					}
				: undefined

	// ---------- sending to contacts ----------
	if (attempts) {
		const files = items.map((item) => ({
			name: item.name,
			folder: item.files != null,
		}))
		const sizes = items.map((item) => item.size)
		const errorOf = (a: SendAttempt): CoreError | string | undefined => {
			if (a.error) return a.error
			const transfer = a.transfer ? transfers[a.transfer] : undefined
			const state = transfer?.states[sender.keyOf(a.recipient)]
			if (state?.kind === 'failed') return state.error
			if (transfer?.outcome?.kind === 'failed') return transfer.outcome.error
			return undefined
		}
		// The send's one History row, which every further attempt ends up in (#593).
		const recordOf = (a: SendAttempt) => {
			const id = a.transfer ?? a.outbox
			return id ? records?.find((r) => r.standsFor.includes(id)) : undefined
		}
		// The standby copy a holder keeps beside an offer still waiting (ADR 0013).
		const besideOf = ({ standby }: SendAttempt) =>
			standby ? outbox.find((e) => e.id === standby) : undefined
		// "Hand to Office PC" once, for everyone the send still waits for (ADR 0013).
		const holder = allContacts?.find((c) => c.handTo)
		// None of mine holds yet, but this desktop could (#571).
		const idle = holder ? undefined : idleDesktop(allContacts)
		const handable: { send: HandOver; name: string }[] = []
		// A holder takes it or has it: the row draws its route (#846), and the
		// words under say only what that can't. `next` is what it waits for.
		const onHolder = (entry: OutboxEntry | undefined, next: string) => {
			const state = entry?.state.kind
			if (!entry || (state !== 'copying' && state !== 'held')) return undefined
			const held = state === 'held'
			return {
				value: 0,
				route: outboxRoute(entry, allContacts ?? [], t),
				hint: held ? t('route.canClose') : undefined,
				status: held
					? (entry.note ?? next)
					: (handOverStatus(entry, allContacts, t) ?? ''),
				// Held: settled, so the footer offers "Send more", not a Cancel
				// that would end the offer and delete the held copy with it.
				stage: held ? ('held' as const) : ('asking' as const),
			}
		}
		const rows = attempts.map((attempt): Row => {
			const recipient = attempt.recipient
			const d =
				recipient.kind === 'contact'
					? byId(recipient.id)
					: recipient.kind === 'nearby'
						? byId(recipient.deviceId)
						: recipient.kind === 'request'
							? byId(recipient.link)
							: undefined
			const contact = d?.face ?? { name: t('history.row.unknownDevice') }
			const handTo = (send: HandOver) => {
				if (
					holder &&
					recipient.kind === 'contact' &&
					holder.id !== recipient.id
				)
					handable.push({ send, name: contact.name })
			}
			const rec = recordOf(attempt)
			if (attempt.error)
				return {
					contact,
					// What they have from before still counts.
					result: rec?.results[sender.keyOf(recipient)],
					value: 0,
					status: attempt.error,
					tone: 'error',
					stage: 'failed',
				}
			// Asked to stop, and it hasn't ended: a save that was done may still win.
			const requested = (value = 0): Row => ({
				contact,
				value,
				status: t('transfer.cancelRequested'),
				stage: 'stopping',
			})
			if (sender.stopping && !attempt.transfer && !attempt.outbox)
				return requested()
			// Offline: the Outbox keeps it, maybe on a holder, until they're back.
			if (attempt.outbox && !attempt.transfer) {
				const id = attempt.outbox
				const entry = outbox.find((e) => e.id === id)
				const row = entry && outboxRow(entry, allContacts ?? [], t)
				const kept = onHolder(
					entry,
					t('devices.route.arrives', { name: contact.name })
				)
				if (kept) return { contact, ...kept }
				if (row?.handTo) handTo({ kind: 'queued', id })
				if (row?.turnOn)
					handable.push({ send: { kind: 'queued', id }, name: contact.name })
				return {
					contact,
					value: 0,
					// Not listed yet: the list can lag the send that queued it.
					status:
						row?.status ??
						waitingStatus(
							'none',
							contact.name,
							(recipient.kind === 'contact' &&
								devices.find((c) => c.id === recipient.id)?.reach.length) ||
								0,
							d?.contact?.deviceKind,
							t
						),
					shimmer: row?.shimmer,
					stage: 'offline',
				}
			}
			const transfer = attempt.transfer
				? transfers[attempt.transfer]
				: undefined
			if (!transfer)
				return attempt.gone
					? {
							contact,
							value: 0,
							status: t('history.status.cancelled'),
							stage: 'declined',
						}
					: {
							contact,
							value: 0,
							status: attempt.transfer
								? t('sendScreen.connecting', { name: contact.name })
								: t('sendScreen.preparing'),
							stage: 'asking',
						}
			const key = sender.keyOf(recipient)
			const state = transfer.states[key]
			const moved = transfer.progress[key]
			const value = moved ? percent(moved.done, moved.total) : 0
			// An attempt with only the failed files says nothing of the others.
			const merged =
				transfer.outcome &&
				rec?.retries.rows.length &&
				!isRetrying(rec, recipient) &&
				rec.results[key]
			const result = merged || transfer.results[key]
			if (result && result.delivery !== 'pending') {
				const row = { contact, result, status: deliveryText(result) }
				if (outcomeTone([result]) === 'success')
					return { ...row, value: 100, tone: 'success', stage: 'done' }
				switch (result.delivery) {
					case 'queued':
					case 'held':
						return { ...row, value: 0, stage: 'offline' }
					case 'declined':
						return { ...row, value: 0, tone: 'error', stage: 'declined' }
					case 'noAnswer':
						return {
							...row,
							value: 0,
							hint: t('error.noAnswer'),
							tone: 'warning',
							stage: 'declined',
						}
					case 'cancelled':
						return { ...row, value: 0, stage: 'declined' }
					case 'unconfirmed':
						return {
							...row,
							value,
							hint: t('error.unconfirmed'),
							tone: 'warning',
							stage: 'failed',
						}
					case 'failed': {
						const error = errorOf(attempt)
						return {
							...row,
							value,
							// A dead request link needs a new one, not another try.
							status: isLinkExpired(error)
								? describeError(error)
								: t('sendScreen.peerFailed'),
							tone: 'error',
							stage: 'failed',
						}
					}
					default:
						return { ...row, value, tone: 'error', stage: 'failed' }
				}
			}
			if (!transfer.outcome && (transfer.cancelling || sender.stopping))
				return requested(value)
			if (state?.kind === 'transferring' && allMoved(transfer, key))
				return {
					contact,
					value: 100,
					status: t('transfer.waitingConfirm'),
					stage: 'finishing',
				}
			if (state?.kind === 'transferring') {
				const route = routeStatus(transfer)
				// Only Waft's own transfers go in order; LocalSend sends several at once.
				// And a retry's may be only some of the files listed here.
				const ordered =
					transfer.items.length === files.length &&
					(recipient.kind !== 'nearby' ||
						!recipient.deviceId.startsWith('localsend:'))
				const file =
					moved && ordered ? fileAt(sizes, moved.done, moved.total) : 0
				const status = route ?? t('sendScreen.sending')
				return {
					contact,
					value,
					status:
						files.length > 1 && ordered
							? t('sendScreen.fileOf', {
									n: file + 1,
									count: files.length,
									status,
								})
							: status,
					stage: 'moving',
					file,
					relay: !!route && transfer.routes[key] === 'relay',
				}
			}
			// Still reaching them: not asked yet, so nothing to hand over.
			if (!state || state.kind === 'connecting')
				return {
					contact,
					value: 0,
					status: t('sendScreen.connecting', { name: contact.name }),
					stage: 'asking',
				}
			// Waiting for their answer: a copy beside it, or the button to make one.
			const beside = besideOf(attempt)
			const kept = onHolder(beside, t('sendScreen.waitingAccept'))
			if (kept) return { contact, ...kept }
			const seals = recipient.kind === 'contact' && d?.contact?.seals
			if (!beside && seals && recipient.kind === 'contact')
				handTo({
					kind: 'waiting',
					transfer: transfer.id,
					contact: recipient.id,
				})
			return {
				contact,
				value: 0,
				status: t('sendScreen.waitingAccept'),
				stage: 'asking',
			}
		})
		// Counted over everyone, the ones in the Outbox too. A standby copy
		// settles a row whose offer still waits.
		const [title = t('outcome.pending'), ...others] = outcomeParts(
			rows.map(
				(r) =>
					r.result ?? {
						delivery: settledAs[r.stage ?? 'asking'] ?? 'pending',
						items: null,
					}
			)
		)
		// A row that ended declined or failed can be sent again, to that person only.
		const shown = rows.map((keyless, i): ProgressRow => {
			const attempt = attempts[i]
			if (!attempt) return keyless
			const row = { ...keyless, id: sender.keyOf(attempt.recipient) }
			const hint = attempt.missing
				? t('sendScreen.someFilesGone', { count: attempt.missing })
				: row.hint
			if (row.stage !== 'failed' && row.stage !== 'declined')
				return { ...row, hint }
			// Trying the same dead request link again can't work.
			// Shown like a no: settled, nothing moved, nothing to retry.
			if (isLinkExpired(errorOf(attempt)))
				return { ...row, hint, stage: 'declined' }
			const to = attempt.recipient
			const name = row.contact.name
			if (attempt.filesGone)
				return {
					...row,
					hint,
					status: attempt.error ?? '',
					action: (
						<Button
							size="sm"
							aria-label={t('sendScreen.pickAgainFor', { name })}
							onClick={() => void pickAgain([to])}
						>
							{t('sendScreen.pickAgain')}
						</Button>
					),
				}
			const away =
				to.kind === 'nearby' &&
				row.stage === 'failed' &&
				!nearby?.some((d) => d.id === to.deviceId)
			// Sent whole but never confirmed: ask before sending a second copy.
			const rec = recordOf(attempt)
			const ended = attempt.transfer && transfers[attempt.transfer]?.outcome
			const id = rec?.id ?? (attempt.transfer || '')
			const next = rec?.next[sender.keyOf(to)]
			const checked =
				ended && next === 'check' ? delivery.of(id, to) : undefined
			const ask = checked && !checked.inconclusive
			const shared = {
				...row,
				hint: checked?.note || hint,
				status: away ? t('sendScreen.notNearby') : row.status,
			}
			// Tried again from History or a notification: one attempt at a time.
			if (rec && isRetrying(rec, to))
				return { ...shared, status: t('history.sentAgain') }
			if (rec && next === 'retryFailed')
				return {
					...shared,
					action: (
						<Button
							size="sm"
							aria-label={t('history.retryFailedFor', { name })}
							onClick={() => void sender.retryFailed(rec.id, [to])}
						>
							{t('history.retryFailed')}
						</Button>
					),
				}
			return {
				...shared,
				action: ask ? (
					<Button
						size="sm"
						aria-label={t('deliveryCheck.checkWith', { name })}
						onClick={() => void delivery.check(id, to)}
					>
						{t('deliveryCheck.check')}
					</Button>
				) : (
					<Button
						size="sm"
						aria-label={t('sendScreen.sendAgainTo', { name })}
						onClick={() =>
							rec && mayCopy(rec, to)
								? setCopies({ to, name })
								: void sender.sendAgain(to)
						}
					>
						{t('history.sendAgain')}
					</Button>
				),
			}
		})
		// Everyone it failed for, in one go.
		const record = attempts.map(recordOf).find((r) => r?.retries.to.length)
		const retryable = attempts
			.filter((a) => !a.filesGone && recordOf(a) === record)
			.map((a) => a.recipient)
			.filter((to) => record?.next[sender.keyOf(to)] === 'retryFailed')
		const settled: ProgressRow['stage'][] = [
			'done',
			'failed',
			'declined',
			'offline',
			'held',
		]
		const done = rows.every((r) => settled.includes(r.stage))
		// Settled, but waiting on this device: a held one has left it.
		const waiting = rows.filter((r) => r.stage === 'offline').length
		// The first failure, for "Report this" once every row has settled.
		// A dead request link, or nobody answering, is no fault to report.
		const failure = attempts
			.map(errorOf)
			.find((f) => f !== undefined && !isLinkExpired(f) && !isNoAnswer(f))
		// A browser always goes through the relay, so only the app has advice.
		const relayed =
			IS_TAURI &&
			attempts.some((a) => {
				const transfer = a.transfer ? transfers[a.transfer] : undefined
				const key = sender.keyOf(a.recipient)
				return (
					!transfer?.outcome &&
					!transfer?.cancelling &&
					transfer?.states[key]?.kind === 'transferring' &&
					!allMoved(transfer, key) &&
					transfer.routes[key] === 'relay'
				)
			})
		const keeper = holder ?? idle
		const hand =
			keeper && handable.length > 0
				? {
						holder: keeper,
						turnOn: !holder,
						sends: handable.map((h) => h.send),
						names: handable.map((h) => h.name),
					}
				: undefined
		const invested = () =>
			attempts.some((a) => {
				const transfer = a.transfer ? transfers[a.transfer] : undefined
				return !!transfer && asksBeforeStop(transfer)
			})
		return (
			<ScreenShell
				title={title}
				action={(() => {
					const next = done ? (
						<Button
							size="lg"
							variant={hand ? 'outline' : 'default'}
							onClick={finish}
						>
							<TextMorph as="span">{t('sendScreen.sendMore')}</TextMorph>
						</Button>
					) : (
						<Button
							size="lg"
							variant="ghost"
							// Not `disabled`, which would drop keyboard focus.
							aria-disabled={sender.stopping}
							className="aria-disabled:opacity-64"
							onClick={() => {
								if (sender.stopping) return
								if (invested()) setStopOpen(true)
								else sender.cancel()
							}}
						>
							<TextMorph as="span">{t('sendScreen.cancel')}</TextMorph>
						</Button>
					)
					if (!hand) return next
					return (
						<div className="flex flex-col gap-2">
							<p
								role={hand.turnOn && turnOnFailed ? 'alert' : undefined}
								className="m-0 text-center text-muted-foreground text-xs"
							>
								{(hand.turnOn && turnOnFailed) ||
									handHint(hand.holder, hand.names, t, hand.turnOn)}
							</p>
							{/* Above, so Cancel stays where it was when this offer turns up. */}
							<div className="flex flex-col gap-2 *:rounded-full">
								<HandButton
									holder={hand.holder}
									sends={hand.sends}
									names={hand.names}
									turnOn={hand.turnOn}
									onTurnOnFailed={setTurnOnFailed}
									size="lg"
									primary
								/>
								{next}
							</div>
						</div>
					)
				})()}
			>
				<ConfirmSheet
					open={stopOpen && !done}
					onOpenChange={setStopOpen}
					title={t('sendScreen.stopTitle')}
					body={t('sendScreen.stopBody')}
					action={t('sendScreen.stopSend')}
					dismiss={t('sendScreen.keepSending')}
					onConfirm={sender.cancel}
				/>
				<ConfirmSheet
					open={!!copies}
					onOpenChange={(o) => !o && setCopies(undefined)}
					title={t('history.copiesTitle')}
					body={t('history.copiesBody', { name: copies?.name ?? '' })}
					action={t('history.sendAgain')}
					onConfirm={() => copies && void sender.sendAgain(copies.to)}
				/>
				<p role="status" className="sr-only">
					{delivery.said}
				</p>
				<RecipientProgress
					recipients={shown}
					source={{
						title: t('sendScreen.items', { count: items.length }),
						detail: formatFileSize(
							items.reduce((sum, item) => sum + item.size, 0)
						),
						files,
					}}
				/>
				{/* Below the rows: it appears just as their buttons do. */}
				{others.length > 0 && (
					<p role="status" className="text-muted-foreground text-sm">
						{others.join(' · ')}
					</p>
				)}
				{record && retryable.length > 1 && (
					<Button
						variant="secondary"
						className="self-center rounded-full"
						onClick={() => void sender.retryFailed(record.id, retryable)}
					>
						{t('history.retryFailedFor', {
							name: t('history.row.devices', { count: retryable.length }),
						})}
					</Button>
				)}
				{done && failure && (
					<div className="flex justify-center">
						<ReportThis what="send" error={failure} />
					</div>
				)}
				{relayed && <RelayHint />}
				{/* A browser tab's send ends when the tab closes; the app's goes on. */}
				{IS_WEB && request ? (
					<BrowserLinkNotes
						direction="upload"
						link={request}
						active={!done || waiting > 0}
					/>
				) : (
					(!done || waiting > 0) && (
						<p className="text-center text-muted-foreground text-xs">
							{IS_WEB
								? t('browserLink.keepOpen')
								: waiting
									? t('outboxScreen.waitsHere', { count: waiting })
									: t('sendScreen.keepsGoing')}
						</p>
					)
				)}
			</ScreenShell>
		)
	}

	// ---------- someone is downloading from the link or code ----------
	if (shared) {
		const { transfer } = shared
		const outcome = transfer.outcome
		// Any outcome ends the screen; its result says how it went.
		const done = outcome != null
		const results = Object.values(transfer.results)
		const live = !done && transfer === linkTransfer
		const ok = (done || live) && outcomeTone(results) === 'success'
		const pct = percent(transfer.done, transfer.total)
		return (
			<ScreenShell
				title={shared.title}
				action={
					<Button
						size="lg"
						variant={done ? 'default' : 'ghost'}
						onClick={() =>
							done
								? finish()
								: void (live ? sender.endLink() : sender.stopLink())
						}
					>
						<TextMorph as="span">
							{t(done ? 'sendScreen.sendMore' : 'sendScreen.stopSharing')}
						</TextMorph>
					</Button>
				}
			>
				<RecipientProgress
					recipients={[
						{
							contact: { name: shared.who },
							value: ok ? 100 : pct,
							status:
								done || live
									? outcomeParts(results).join(' · ')
									: transfer.cancelling
										? t('transfer.cancelRequested')
										: allMoved(transfer)
											? t('transfer.waitingConfirm')
											: t('sendScreen.sending'),
							tone: ok ? 'success' : done ? 'error' : 'default',
						},
					]}
				/>
				{live && (
					<ShareLink
						url={transfer.link ?? ''}
						onShare={share ? () => share(transfer.link ?? '') : undefined}
						expiresAtMs={transfer.linkExpiresAtMs ?? undefined}
						note={t('sendScreen.linkStillWorks')}
					/>
				)}
				{outcome?.kind === 'failed' && (
					<div className="flex justify-center">
						<ReportThis what="send" error={outcome.error} />
					</div>
				)}
			</ScreenShell>
		)
	}

	// ---------- idle / picked ----------
	const hasFiles = items.length > 0
	// Picked files ask one question: who gets them (#910). A countdown has its answer.
	const asking = hasFiles && !undo && !request
	const names = pickedRows.flatMap((id) => byId(id)?.name ?? [])
	const [first, second] = names
	const total = items.reduce((sum, item) => sum + item.size, 0)
	const rows = items.map((item) => toItem(item, t))
	const sendLabel = !first
		? t('sendScreen.pickWho')
		: !second
			? t('sendScreen.sendToOne', { name: first })
			: names.length === 2
				? t('sendScreen.sendToTwo', {
						first: clip(first),
						second: clip(second),
					})
				: t('sendScreen.sendToMany', {
						name: clip(first),
						count: names.length - 1,
					})
	const faceFirstDevice = faceFirst ? byId(faceFirst) : undefined
	const undoDevice = undo ? byId(undo.id) : undefined
	const pickers: [string, Icon, () => Promise<SendItem[]>][] = [
		[t('sendScreen.photos'), ImageIcon, () => sender.pickMedia()],
		[t('sendScreen.files'), FileIcon, () => sender.pickFiles()],
		[t('sendScreen.folder'), FolderSimpleIcon, () => sender.pickFolder()],
	]

	return (
		<>
			<ScreenShell
				title={t(asking ? 'sendScreen.who' : 'sendScreen.title')}
				action={
					hasFiles && !undo && (targets.length || !loaded) ? (
						<div className="flex min-w-0 flex-col gap-1 *:rounded-full">
							{/* For someone who isn't in the list, however long it is. */}
							{!request && (
								<Button
									variant="ghost"
									className="text-muted-foreground"
									onClick={openLink}
								>
									<LinkIcon aria-hidden />
									{t('sendScreen.shareLink')}
								</Button>
							)}
							<Button
								size="lg"
								disabled={!first}
								data-tap
								onClick={() => send(pickedRows)}
							>
								<TextMorph as="span" className="min-w-0 truncate">
									{sendLabel}
								</TextMorph>
							</Button>
						</div>
					) : undefined
				}
			>
				{request ? (
					<BrowserLinkNotes direction="upload" link={request} />
				) : (
					<BrowserRelayNote />
				)}
				{request && (
					<p className="text-muted-foreground text-sm">
						{isAppLink(request)
							? t('sendScreen.appIntro')
							: t('sendScreen.requestIntro', { name: targets[0]?.name ?? '' })}
					</p>
				)}
				{hasFiles ? (
					<SelectionCard
						key={sender.turn}
						title={t('sendScreen.items', {
							count: rows.length,
						})}
						total={formatFileSize(total)}
						items={rows}
						onClear={clear}
						onRemove={remove}
					>
						<DropTarget
							compact
							dragging={sender.dragging}
							onFiles={() => void sender.pickFiles(true)}
							onFolder={() => void sender.pickFolder(true)}
							onText={() => setTextOpen(true)}
						/>
					</SelectionCard>
				) : (
					<DropTarget
						dragging={sender.dragging}
						onFiles={() => void sender.pickFiles()}
						onFolder={() => void sender.pickFolder()}
						onText={() => setTextOpen(true)}
					/>
				)}
				{targets.length && hasFiles ? (
					<FaceRow
						large
						label={request && t('sendScreen.sendTo')}
						contacts={targets.map((d) => d.face)}
						selected={pickedRows}
						add={request ? undefined : t('sendScreen.add')}
						onSelect={(i) => onFace(targets[i])}
						onAdd={() => setAdding(true)}
					/>
				) : targets.length ? (
					<>
						{mine.length > 0 && (
							<FaceRow
								label={t('contacts.myDevices')}
								contacts={mine.map((d) => d.face)}
								selected={pickedRows}
								onSelect={(i) => onFace(mine[i])}
							/>
						)}
						<FaceRow
							label={t(request ? 'sendScreen.sendTo' : 'contacts.title')}
							contacts={people.map((d) => d.face)}
							selected={pickedRows}
							add={request ? undefined : t('sendScreen.add')}
							onSelect={(i) => onFace(people[i])}
							onAdd={() => navigate('/contacts')}
						/>
					</>
				) : loaded || request ? (
					<section className="flex flex-col items-center gap-3 py-6 text-center">
						<div className="flex -space-x-3">
							{/* The faces bob out of step, like seeds drifting: the screen feels alive while it waits. */}
							{['You', 'Phone', 'Friend'].map((name, i) => (
								<motion.span
									key={name}
									animate={{ y: [0, -4, 0] }}
									transition={{
										duration: 3,
										delay: i * 0.4,
										repeat: Number.POSITIVE_INFINITY,
										ease: 'easeInOut',
									}}
								>
									<ContactFace contact={{ name }} size={56} showLabel={false} />
								</motion.span>
							))}
						</div>
						<h2 className="font-semibold text-lg">
							{t(hasFiles ? 'sendScreen.nobodyTitle' : 'sendScreen.emptyTitle')}
						</h2>
						<p className="max-w-xs text-muted-foreground text-sm">
							{t(hasFiles ? 'sendScreen.nobodyBody' : 'sendScreen.emptyBody')}
						</p>
						{hasFiles ? (
							// With files in hand, a link sends them now; adding someone comes after.
							<div className="flex flex-col gap-2 *:rounded-full">
								<Button size="lg" onClick={openLink}>
									<LinkIcon aria-hidden />
									{t('sendScreen.shareLink')}
								</Button>
								<Button
									size="lg"
									variant="secondary"
									onClick={() => setAdding(true)}
								>
									{t('sendScreen.addContact')}
								</Button>
							</div>
						) : (
							<>
								<Button
									className="rounded-full"
									onClick={() => navigate('/contacts')}
								>
									{t('sendScreen.addContact')}
								</Button>
								<Button
									variant="ghost"
									className="rounded-full"
									aria-describedby="empty-link-note"
									onClick={() => void linkFirst()}
								>
									<LinkIcon aria-hidden />
									{t('sendScreen.emptyLink')}
								</Button>
								<p
									id="empty-link-note"
									className="-mt-2 text-muted-foreground text-xs"
								>
									{t('sendScreen.emptyLinkNote')}
								</p>
							</>
						)}
					</section>
				) : (
					// Contacts still loading: hold a row of faces, not the empty state.
					<div className="min-h-28" />
				)}

				{/* Last: it arrives after the screen does. */}
				{!request && !hasFiles && <OpenAtLoginCard />}
				{/* Here, not on People: the files stay in sight, and who is added joins the list. */}
				<AddContactSheet open={adding} onOpenChange={setAdding} />
				<TextSheet
					open={textOpen}
					onOpenChange={setTextOpen}
					onAdd={sender.addText}
				/>
				{/* Rises like a toast and drops away when the window closes or is undone. */}
				<AnimatePresence>
					{undo && undo.left > 0 && undoDevice && (
						<motion.div
							key="undo"
							initial={{ opacity: 0, y: 24, scale: 0.92 }}
							animate={{ opacity: 1, y: 0, scale: 1 }}
							exit={{ opacity: 0, y: 16, scale: 0.96 }}
							transition={spring.bouncy}
							className="mt-auto"
						>
							<UndoSend
								contact={undoDevice.face}
								what={t('sendScreen.items', {
									count: items.length,
								})}
								secondsLeft={undo.left}
								onUndo={() => setUndo(null)}
								onSendNow={() => setUndo((u) => u && { ...u, left: 0 })}
							/>
						</motion.div>
					)}
				</AnimatePresence>
			</ScreenShell>

			<Drawer
				open={!!faceFirstDevice}
				onOpenChange={(o) => !o && setFaceFirst(null)}
			>
				<DrawerPopup showBar>
					<DrawerPanel className="flex flex-col gap-4">
						<DrawerTitle>
							{faceFirstDevice &&
								t('sendScreen.sendToOne', {
									name: faceFirstDevice.name,
								})}
						</DrawerTitle>
						{faceFirstDevice && (
							<div className="flex justify-center">
								<ContactFace
									contact={faceFirstDevice.face}
									size={64}
									selected
								/>
							</div>
						)}
						<div className="grid grid-cols-3 gap-2">
							{pickers.map(([label, PickerIcon, browse], i) => (
								<motion.button
									key={label}
									type="button"
									initial={{ opacity: 0, y: 12 }}
									animate={{
										opacity: 1,
										y: 0,
										transition: { ...spring.bouncy, delay: 0.1 + i * 0.05 },
									}}
									whileTap={{ scale: 0.95 }}
									onClick={() => faceFirst && pickFor(faceFirst, browse)}
									className="flex flex-col items-center gap-1.5 rounded-3xl bg-muted/60 py-4 text-sm"
								>
									<PickerIcon weight="fill" className="size-6" />
									{label}
								</motion.button>
							))}
						</div>
					</DrawerPanel>
				</DrawerPopup>
			</Drawer>

			<Drawer open={linkOpen} onOpenChange={setLinkOpen}>
				<DrawerPopup showBar>
					<DrawerPanel className="flex flex-col gap-4">
						<DrawerTitle>{t('sendScreen.share')}</DrawerTitle>
						<ShareTabs tab={shareTab} onChange={(tab) => void showShare(tab)} />
						{/* As tall as the link and its QR, so loading and switching tabs keep the sheet still. */}
						<div
							className={cn(
								'flex flex-col justify-center gap-4',
								share ? 'min-h-104' : 'min-h-90'
							)}
						>
							{shareTab === 'code' ? (
								codeError ? (
									<StatusNotice
										tone="error"
										title={t('sendScreen.failed')}
										action={
											codeFailure && (
												<ReportThis
													what="send"
													error={codeFailure}
													onOpen={() => setLinkOpen(false)}
												/>
											)
										}
									>
										{codeError}
									</StatusNotice>
								) : codeTransfer?.wormholeCode ? (
									<ShareCode
										code={codeTransfer.wormholeCode}
										note={t('sendScreen.codeNote')}
									/>
								) : (
									<Waiting title={t('contacts.add.makingCode')} />
								)
							) : (
								linkError
							)}
							{shareTab === 'code' ? null : linkTransfer?.outcome?.kind ===
								'expired' ? (
								<StatusNotice tone="info" title={t('sendScreen.linkExpired')}>
									{t('sendScreen.linkExpiredBody')}
								</StatusNotice>
							) : linkError ? null : linkTransfer?.link ? (
								<ShareLink
									url={linkTransfer.link}
									onShare={
										share ? () => share(linkTransfer.link ?? '') : undefined
									}
									expiresAtMs={linkTransfer.linkExpiresAtMs ?? undefined}
									note={t('sendScreen.linkNote')}
								/>
							) : (
								<Waiting title={t('sendScreen.makingLink')} />
							)}
						</div>
						<div className="flex gap-2 *:flex-1 *:rounded-full">
							<Button
								size="lg"
								variant="secondary"
								onClick={async () => {
									setLinkOpen(false)
									await sender.stopLink()
								}}
							>
								{t('sendScreen.stop')}
							</Button>
							{shareTab === 'link' &&
								(linkError || linkTransfer?.outcome?.kind === 'expired') && (
									<Button size="lg" onClick={() => void sender.shareLink()}>
										{t('sendScreen.newLink')}
									</Button>
								)}
							{shareTab === 'code' && codeError && (
								<Button size="lg" onClick={() => void sender.shareCode()}>
									{t('sendScreen.newCode')}
								</Button>
							)}
						</div>
					</DrawerPanel>
				</DrawerPopup>
			</Drawer>
		</>
	)
}

/** Link/QR or Wormhole code, for someone who isn't paired. */
function ShareTabs({
	tab,
	onChange,
}: {
	tab: 'link' | 'code'
	onChange: (tab: 'link' | 'code') => void
}) {
	const { t } = useTranslation()
	const tabs = {
		link: [t('sendScreen.tabLink'), LinkIcon],
		code: [t('sendScreen.tabCode'), KeyIcon],
	} as const
	return (
		<Segmented
			value={tab}
			options={['link', 'code'] as const}
			label={(k) => tabs[k][0]}
			icon={(k) => tabs[k][1]}
			onChange={onChange}
		/>
	)
}
