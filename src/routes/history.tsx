import {
	type ReactNode,
	type Ref,
	useEffect,
	useId,
	useRef,
	useState,
} from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { ConfirmSheet } from '@/components/sections/ConfirmSheet'
import { CopyButton } from '@/components/sections/CopyButton'
import {
	ExternalLinkTarget,
	RUNNING,
	useExternalLinkTarget,
} from '@/components/sections/ExternalLinks'
import {
	type HistoryEntry,
	HistoryList,
	toneText,
} from '@/components/sections/HistoryList'
import { HoldingForOthers } from '@/components/sections/HoldingForOthers'
import {
	RunningDetails,
	RunningTransfers,
} from '@/components/sections/RunningTransfers'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { TransferSheet } from '@/components/sections/TransferSheet'
import { WaitingToSend } from '@/components/sections/WaitingToSend'
import { useSenderContext } from '@/components/sender/SenderProvider'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { toastManager } from '@/components/ui/toast'
import {
	type Contact,
	errorMessage,
	type HistoryEntry as HistoryRecord,
	type Recipient,
	recipientKey,
	type TransferOutcome,
	type TransferView,
	useClient,
	useContacts,
	useHistory,
	useNearby,
	useOutbox,
	usePlaced,
	useTransfers,
} from '@/core'
import {
	activityText,
	useActivity,
	useHistoryActivity,
} from '@/hooks/useActivity'
import { useDeliveryCheck } from '@/hooks/useDeliveryCheck'
import { useKeptDownload } from '@/hooks/useKeptDownload'
import { useRouteDetail } from '@/hooks/useRouteDetail'
import { isFilesGone } from '@/hooks/useSender'
import { useTranslation } from '@/i18n'
import {
	deliveryText,
	outcomeText,
	outcomeTone,
	partlySaved,
} from '@/i18n/outcome'
import { leftOutbox } from '@/lib/activity'
import { isAppLink } from '@/lib/app-link'
import { saveAgain } from '@/lib/browser-save'
import {
	androidFolderOf,
	asksBeforeStop,
	formatFileSize,
	itemsTitle,
	offerFace,
	pickId,
	routeLabel,
	runningStage,
	toFace,
} from '@/lib/format'
import { IS_ANDROID, IS_IOS, IS_WEB } from '@/lib/platform'
import { mayCopy } from '@/lib/recovery'
import { outboxRow } from '@/lib/send-lifecycle'
import { cn } from '@/lib/utils'

// Desktop shows a file in its folder; Android opens it (it has no "reveal");
// the iOS app opens the Files app at it.
const CAN_REVEAL = !IS_WEB

const tones = {
	completed: 'success',
	failed: 'error',
	cancelled: 'muted',
	expired: 'muted',
	declined: 'muted',
	heldExpired: 'muted',
	heldRemoved: 'error',
} as const satisfies Record<TransferOutcome['kind'], HistoryEntry['tone']>

const statusKeys = {
	completed: 'history.status.completed',
	failed: 'history.status.failed',
	cancelled: 'history.status.cancelled',
	expired: 'history.status.expired',
	declined: 'history.status.declined',
	heldExpired: 'history.status.heldExpired',
	heldRemoved: 'outcome.removed',
} as const

/** What each recipient of a send got. Receives, and sends from before the core
 * kept this, have only their outcome. */
const resultsOf = (rec: HistoryRecord) =>
	rec.direction === 'send' ? Object.values(rec.results) : []

/** A receive of files already here says so, not that it saved them again
 * (#400). An old row a holder delivered claims the holder's word (#321). */
function statusText(
	rec: HistoryRecord,
	t: ReturnType<typeof useTranslation>['t']
) {
	const results = resultsOf(rec)
	if (results.length) return outcomeText(results)
	const some = rec.outcome.kind !== 'completed' && partlySaved(rec.results)
	if (some) return some
	// A browser's receive: saved where it says, or only handed to its downloads.
	if (IS_WEB && rec.savedTo) return t('history.savedTo', { name: rec.savedTo })
	if (Object.values(rec.results).some((r) => r.delivery === 'received'))
		return t('history.downloadRequested')
	if (rec.alreadyHere) return t('outcome.alreadyHere')
	if (rec.route === 'held' && rec.outcome.kind === 'completed')
		return t(rec.unverified ? 'outcome.holderSays' : 'outcome.delivered')
	return t(statusKeys[rec.outcome.kind])
}

function toneOf(rec: HistoryRecord): HistoryEntry['tone'] {
	const results = resultsOf(rec)
	return results.length ? outcomeTone(results) : tones[rec.outcome.kind]
}

/** Outcome, plus the route that carried most of it when one is known. */
function statusOf(
	rec: HistoryRecord,
	t: ReturnType<typeof useTranslation>['t']
) {
	const status = statusText(rec, t)
	return rec.route && rec.route !== 'held'
		? `${status} · ${routeLabel(rec.route)}`
		: status
}

/** Completed rows shown at first, and added by each Show older: History keeps
 * 500, and every one redraws while a transfer runs. */
const PAGE = 50

/** How long a tap on "Something is waiting for you" waits for it: as long as
 * the phone stays awake for a push (WakeWindow). */
const WAKE_WAIT_MS = 120_000
/** And a tap on a progress notification: the core lists what runs at once. */
const SEEK_MS = 5000

/** Made once: making one per row took most of a redraw during a transfer. */
const dayFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })

/** One of History's three places, saying so when nothing is in it. */
function Section({
	title,
	empty,
	headingRef,
	children,
}: {
	title: string
	empty?: string | false
	headingRef?: Ref<HTMLHeadingElement>
	children: ReactNode
}) {
	const id = useId()
	return (
		<section aria-labelledby={id} className="flex flex-col gap-2">
			<h2
				id={id}
				ref={headingRef}
				tabIndex={-1}
				className="px-1 font-semibold text-base outline-none"
			>
				{title}
			</h2>
			{empty ? (
				<p className="m-0 px-1 text-muted-foreground text-sm">{empty}</p>
			) : (
				children
			)}
		</section>
	)
}

/** A row sent again from here: how that is going, shown on the row. */
interface Resent {
	transfer?: string
	/** The Outbox entry it waits in, for someone offline. */
	queued?: string
	missing?: number
	error?: string
	filesGone?: boolean
	/** Who it was for; null for the core's default. */
	to?: Recipient[] | null
}

/** A text send's words (#142): its one item's text, when it came with it. */
const textOf = (rec: { items: { text?: string | null }[] }) =>
	rec.items.length === 1 ? rec.items[0]?.text : null

/** Who a transfer was with, as a face. */
function peerOf(
	record: { recipients: Recipient[]; peerName?: string | null },
	contacts: Contact[],
	t: ReturnType<typeof useTranslation>['t']
) {
	if (record.recipients.length > 1)
		return {
			name: t('history.row.devices', { count: record.recipients.length }),
		}
	const peer = record.recipients[0]
	if (peer?.kind === 'contact') {
		const contact = contacts.find((c) => c.id === peer.id)
		if (contact) return toFace(contact)
	}
	if (peer?.kind === 'link') return { name: t('sendScreen.someoneWithLink') }
	if (peer?.kind === 'wormhole')
		return { name: t('sendScreen.someoneWithCode') }
	if (peer?.kind === 'request' && isAppLink(peer.link))
		return { name: record.peerName ?? t('nearby.app') }
	return { name: record.peerName ?? t('history.row.unknownDevice') }
}

export function HistoryPage() {
	const { t } = useTranslation()
	const { data: records, error } = useHistory()
	const devices = useContacts().data ?? []
	const client = useClient()
	const navigate = useNavigate()
	const outbox = useOutbox().data
	const nearby = useNearby().data ?? []
	const { running, waiting, asking, offers, stuck, attention, completed } =
		useActivity()
	const counts = useHistoryActivity()
	const [shown, setShown] = useState(PAGE)
	const list = useRef<HTMLDivElement>(null)
	const attentionHeading = useRef<HTMLHeadingElement>(null)
	const completedHeading = useRef<HTMLHeadingElement>(null)
	// An Outbox entry a Send again queued: once it leaves, its own History row takes over.
	const placed = usePlaced().data ?? []
	const transfers = useTransfers()
	const { state, key: visit } = useLocation()
	const [openId, setOpenId] = useRouteDetail(state?.row)
	const [stopId, setStopId] = useState<string | null>(null)
	const live = [...running, ...asking]
	// A tapped progress or "something is waiting" notification names no
	// transfer: open the one that runs, or the one about to start.
	const seeking = openId === RUNNING
	const waited = !!state?.waiting
	const [gaveUp, setGaveUp] = useState<string>()
	const wanted = waited ? live.filter((v) => v.direction === 'receive') : live
	const sole = wanted.length === 1 ? wanted[0]?.id : undefined
	useEffect(() => {
		if (!seeking) return
		if (sole) return setOpenId(sole)
		const timer = setTimeout(
			() => {
				setOpenId(null)
				if (waited) setGaveUp(visit)
			},
			waited ? WAKE_WAIT_MS : SEEK_MS
		)
		return () => clearTimeout(timer)
	}, [seeking, sole, waited, visit, setOpenId])
	// An offer's own prompt has come: what was waited for is here.
	const connecting = seeking && waited && !offers.length
	const waitNote = connecting
		? t('history.connecting')
		: gaveUp === visit && !live.length && !offers.length
			? t('history.nothingCame')
			: undefined
	const stopping = live.find((v) => v.id === stopId)
	const cancel = (id: string) => act(() => client.cancelTransfer(id))
	const stop = (v: TransferView) =>
		asksBeforeStop(v) ? setStopId(v.id) : cancel(v.id)
	const [resent, setResent] = useState<Record<string, Resent>>({})
	const sender = useSenderContext()
	const delivery = useDeliveryCheck()
	/** Sent whole but never confirmed: worth asking before a second copy. */
	const toCheck = (rec: HistoryRecord) =>
		rec.recipients.flatMap((to) => {
			if (rec.next[recipientKey(to)] !== 'check') return []
			return [{ to, ...delivery.of(rec.id, to) }]
		})
	const checkAll = (rec: HistoryRecord) => {
		for (const c of toCheck(rec))
			if (!c.inconclusive) void delivery.check(rec.id, c.to)
	}
	/** What to offer for one person; a check that settled nothing is done with. */
	const nextFor = (rec: HistoryRecord, to: Recipient) => {
		const next = rec.next[recipientKey(to)]
		return next === 'check' && delivery.of(rec.id, to).inconclusive
			? 'sendAgain'
			: next
	}
	/** Who Send again on the whole row goes to: the one person left without it
	 * (several each get their own in the sheet), or everyone again (null) when
	 * nobody missed it. */
	const againTo = (rec: HistoryRecord): Recipient[] | null | undefined => {
		if (!rec.sources.length) return undefined
		const next = rec.recipients.map((to) => nextFor(rec, to))
		if (next.some((n) => n === 'retryFailed' || n === 'check')) return undefined
		const left = rec.recipients.filter((_, i) => next[i] === 'sendAgain')
		if (left.length === 1) return left
		return rec.missed.length ? undefined : null
	}
	// An attempt's own row is part of the send it was for.
	const open = openId
		? records?.find((r) => r.standsFor.includes(openId))
		: undefined
	// Its record takes over in the open sheet once it ends.
	const openRunning = open ? undefined : live.find((v) => v.id === openId)
	useExternalLinkTarget(!open && !openRunning && !!records)
	const openAgainTo = open && againTo(open)
	const revealPath = CAN_REVEAL ? open?.savedTo : null
	const openText = open && textOf(open)
	const keptUntil = useKeptDownload(open?.id)
	// A receive that went well: what it was following, now with a way to open it.
	const arrived =
		open?.direction === 'receive' &&
		open.outcome.kind === 'completed' &&
		!open.needsAttention &&
		!openText &&
		!keptUntil
	const folder = IS_ANDROID && revealPath ? androidFolderOf(revealPath) : null
	const revealLabel = t(
		IS_ANDROID && folder
			? 'receiveScreen.open'
			: IS_IOS
				? 'receiveScreen.showInFiles'
				: 'history.showInFolder'
	)
	const reveal = (path: string) => act(() => client.revealInFolder(path))

	/** What one recipient got; while it waits, where, and on whose desktop. */
	const recipientText = (rec: HistoryRecord, key: string) => {
		const result = rec.results[key]
		if (rec.retries.running.some((to) => recipientKey(to) === key))
			return t('history.sentAgain')
		const id = rec.queued.find(([to]) => recipientKey(to) === key)?.[1]
		const entry = outbox?.find((e) => e.id === id)
		if (entry) return outboxRow(entry, devices, t).status
		const note = toCheck(rec).find((c) => recipientKey(c.to) === key)?.note
		if (note) return note
		return result && deliveryText(result)
	}

	const copy = (text: string) =>
		navigator.clipboard.writeText(text).then(
			() => toastManager.add({ title: t('contacts.add.copied') }),
			() =>
				toastManager.add({ title: t('shareLink.copyFailed'), type: 'error' })
		)

	const act = (run: () => Promise<unknown>) => {
		setOpenId(null)
		run().catch((error) =>
			toastManager.add({
				title: t('contacts.failed'),
				description: errorMessage(error),
				type: 'error',
			})
		)
	}

	/** The row leaves Needs attention, and focus with it: keep the place. */
	const keepPlace = () =>
		attentionHeading.current?.focus({ preventScroll: true })
	const handled = (rec: HistoryRecord) => {
		act(() => client.dismissAttention(rec.id))
		keepPlace()
	}

	/** The row is gone for good; the files stay. */
	const remove = (rec: HistoryRecord) => {
		act(() => client.removeHistory(rec.id))
		if (rec.needsAttention) keepPlace()
		else completedHeading.current?.focus({ preventScroll: true })
	}

	/** Starts another attempt from this row, which says how that goes. */
	const start = (
		rec: HistoryRecord,
		to: Recipient[] | null,
		run: () => Promise<Resent | undefined>
	) => {
		setOpenId(null)
		if (rec.needsAttention) keepPlace()
		const set = (state?: Resent) =>
			setResent(({ [rec.id]: _, ...others }) =>
				state ? { ...others, [rec.id]: state } : others
			)
		set({})
		run().then(set, (error) =>
			set({ error: errorMessage(error), filesGone: isFilesGone(error), to })
		)
	}
	// Someone who may have some of it: says so before everything goes again.
	const [copies, setCopies] = useState<{
		rec: HistoryRecord
		to: Recipient[]
	} | null>(null)
	const resend = (rec: HistoryRecord, to: Recipient[] | null) =>
		start(rec, to, async () => {
			const { transfer, queued, missing } = await client.resend(rec.id, to)
			return {
				transfer: transfer ?? undefined,
				queued: queued[0]?.id,
				missing: missing.length || undefined,
			}
		})
	const sendAgain = (rec: HistoryRecord, to: Recipient[] | null) => {
		if (!to?.some((r) => mayCopy(rec, r))) return resend(rec, to)
		setOpenId(null)
		setCopies({ rec, to })
	}
	/** Only what failed, for those it failed for. The row follows by itself. */
	const retryFailed = (rec: HistoryRecord, to: Recipient[]) =>
		start(rec, to, async () => {
			await client.retryFailed(rec.id, to)
			return undefined
		})

	/** The files are gone: pick new ones, with the same people chosen. */
	const pickAgain = async (to: Recipient[]) => {
		sender.reset()
		if (!(await sender.pickFiles()).length) return
		navigate('/', { state: { sendTo: to.map(pickId) } })
	}

	// Not memoised: each row's Send again reads the latest state.
	const entryOf = (rec: HistoryRecord, dated = false): HistoryEntry => {
		const entry: HistoryEntry = {
			id: rec.id,
			direction: rec.direction === 'receive' ? 'in' : 'out',
			title: itemsTitle(rec.items),
			who: peerOf(rec, devices, t),
			when: new Date(rec.startedAtMs).toLocaleString(undefined, {
				dateStyle: dated ? 'medium' : undefined,
				timeStyle: 'short',
			}),
			// The route ("On local network") is detail; the sheet shows it.
			status: statusText(rec, t),
			tone: toneOf(rec),
			onClick: () => setOpenId(rec.id),
		}
		if (rec.needsAttention)
			entry.dismiss = {
				ariaLabel: t('history.handledItem', { title: entry.title }),
				onClick: () => handled(rec),
			}
		const nameOf = (recipients: Recipient[]) =>
			peerOf({ recipients }, devices, t).name
		const again = resent[rec.id]
		const next = again?.transfer ? transfers[again.transfer] : undefined
		const checks = toCheck(rec)
		const left = againTo(rec)
		const actions: HistoryEntry['actions'] = []
		const failed = rec.retries.to
		if (rec.direction === 'send' && failed.length)
			actions.push({
				label: t('history.retryFailed'),
				ariaLabel: t('history.retryFailedFor', { name: nameOf(failed) }),
				onClick: () => retryFailed(rec, failed),
			})
		if (checks.some((c) => !c.inconclusive))
			actions.push({
				label: t('deliveryCheck.check'),
				ariaLabel: t('deliveryCheck.checkWith', {
					name: nameOf(checks.map((c) => c.to)),
				}),
				onClick: () => checkAll(rec),
			})
		// On the row only when someone went without; the sheet has it otherwise.
		if (left || (left === null && rec.outcome.kind === 'failed'))
			actions.push({
				label: t('history.sendAgain'),
				ariaLabel: t('sendScreen.sendAgainTo', {
					name: nameOf(left ?? rec.sendAgainTo),
				}),
				onClick: () => sendAgain(rec, left),
			})
		// Completed only records: its rows ask nothing, and the sheet has it all (#833).
		if (!rec.needsAttention) actions.length = 0
		if (again?.filesGone) {
			const to = again.to ?? rec.sendAgainTo
			entry.status = again.error ?? ''
			entry.tone = 'error'
			entry.actions = [
				{
					label: t('sendScreen.pickAgain'),
					ariaLabel: t('sendScreen.pickAgainFor', { name: nameOf(to) }),
					onClick: () => void pickAgain(to),
				},
			]
		} else if (again?.error) {
			entry.status = again.error
			entry.tone = 'error'
			entry.actions = actions
		} else if (
			again &&
			// Once the core follows the attempt, the row is about the others.
			!rec.retries.running.length &&
			(again.transfer ? !next?.outcome : !leftOutbox(placed, again.queued))
		) {
			// Sent again: the new attempt shows in progress. Until it ends, this
			// row offers no second one.
			// A live transfer decides that; a queued-only send ends when it leaves the Outbox.
			entry.below = true
			entry.tone = 'muted'
			entry.status = again.missing
				? t('sendScreen.someFilesGone', { count: again.missing })
				: again.queued || again.transfer
					? t('history.sentAgain')
					: t('sendScreen.asking')
		} else {
			entry.actions = actions
			const note = checks.find((c) => c.note)?.note
			if (note) entry.status = note
		}
		const text = rec.direction === 'receive' ? textOf(rec) : null
		if (text && !entry.actions?.length)
			entry.actions = [
				{
					label: t('history.copyText'),
					ariaLabel: t('history.copyText'),
					onClick: () => copy(text),
				},
			]
		return entry
	}
	const byDay = new Map<string, HistoryEntry[]>()
	for (const rec of completed.slice(0, shown)) {
		const day = dayFormat.format(rec.startedAtMs)
		byDay.set(day, [...(byDay.get(day) ?? []), entryOf(rec)])
	}
	const groups = [...byDay].map(([day, entries]) => ({ day, entries }))
	const showOlder = () => {
		setShown(shown + PAGE)
		// The button moves down or goes away: go on from the first row it added.
		requestAnimationFrame(() =>
			list.current
				?.querySelectorAll<HTMLElement>('li > button')
				[shown]?.focus({ preventScroll: true })
		)
	}

	/** Who else it went to, when there are several. */
	const recipientList = (
		recipients: Recipient[],
		results: HistoryRecord['results'],
		textFor: (key: string) => string | undefined,
		actionFor?: (to: Recipient, name: string) => ReactNode
	) =>
		recipients.length > 1 && (
			<DrawerPanel>
				<ul className="flex flex-col gap-2 text-sm">
					{recipients.map((to) => {
						const key = recipientKey(to)
						const result = results[key]
						const { name } = peerOf({ recipients: [to] }, devices, t)
						const action = actionFor?.(to, name)
						return (
							result && (
								<li
									key={key}
									className="flex items-center justify-between gap-3"
								>
									{/* With a button beside it, the result goes under the name. */}
									<div
										className={cn(
											'flex min-w-0 flex-1',
											action ? 'flex-col' : 'justify-between gap-3'
										)}
									>
										<span className="min-w-0 truncate">{name}</span>
										<span
											className={cn(
												!action && 'max-w-2/3 shrink-0 text-end',
												toneText[outcomeTone([result])]
											)}
										>
											{textFor(key)}
										</span>
									</div>
									{action}
								</li>
							)
						)
					})}
				</ul>
			</DrawerPanel>
		)

	/** What one of several people can be offered on their own. */
	const recoverButton = (rec: HistoryRecord, to: Recipient, name: string) => {
		const next = nextFor(rec, to)
		if (!next) return null
		const [label, ariaLabel, onClick] = {
			retryFailed: [
				t('history.retryFailed'),
				t('history.retryFailedFor', { name }),
				() => retryFailed(rec, [to]),
			] as const,
			check: [
				t('deliveryCheck.check'),
				t('deliveryCheck.checkWith', { name }),
				() => void delivery.check(rec.id, to),
			] as const,
			sendAgain: [
				t('history.sendAgain'),
				t('sendScreen.sendAgainTo', { name }),
				() => sendAgain(rec, [to]),
			] as const,
		}[next]
		return (
			<Button
				size="sm"
				variant="outline"
				aria-label={ariaLabel}
				onClick={onClick}
			>
				{label}
			</Button>
		)
	}

	// History saves the name when a transfer ends. While it runs, show the
	// same Nearby face that came with the offer.
	const runningPeer = (recipients: Recipient[]) => {
		const peer = recipients[0]
		return recipients.length === 1 && peer?.kind === 'nearby'
			? offerFace({ from: peer.deviceId, sender: null }, devices, nearby)
			: peerOf({ recipients }, devices, t)
	}
	const rows = {
		whoOf: (v: TransferView) => runningPeer(v.recipients),
		// A send from this session has its own screen, with more to do there.
		onOpen: (v: TransferView) =>
			sender.attempts?.some((a) => a.transfer === v.id)
				? navigate('/')
				: setOpenId(v.id),
		onCancel: stop,
	}

	return (
		<ScreenShell title={t('history.title')} nav="history">
			{/* Says when something starts, ends or goes wrong while this is open. */}
			<p role="status" className="sr-only">
				{activityText(counts, t)}
			</p>
			{error && (
				<StatusNotice tone="error" title={t('history.loadFailed')}>
					{error}
				</StatusNotice>
			)}
			<p role="status" className="sr-only">
				{delivery.said}
			</p>
			{records &&
			!records.length &&
			!counts.history &&
			!counts.attention &&
			!waitNote ? (
				<StatusNotice tone="info" title={t('history.empty.title')}>
					{t('history.empty.description')}
				</StatusNotice>
			) : (
				<div className="flex flex-col gap-5">
					<Section
						title={t('history.inProgress')}
						empty={
							!counts.history && (waitNote ?? t('history.inProgressEmpty'))
						}
					>
						<RunningTransfers transfers={running} {...rows} />
						{/* The Outbox has no tab (ADR 0014): its sends wait here, below what's
						    running; on desktops, what this one holds for others follows. */}
						<WaitingToSend sends={waiting} />
						<HoldingForOthers />
					</Section>
					<Section
						title={t('history.attention')}
						headingRef={attentionHeading}
						empty={!counts.attention && t('history.attentionEmpty')}
					>
						<RunningTransfers
							transfers={asking}
							{...rows}
							hintOf={(v) =>
								v.cancelling ? runningStage(v).status : t('history.conflict')
							}
						/>
						{offers.length > 0 && (
							<HistoryList
								groups={[
									{
										entries: offers.map((offer): HistoryEntry => {
											// Only asks again, in the one place that answers.
											const review = () =>
												navigate('/history', {
													replace: true,
													state: { prompt: `offer:${offer.id}` },
												})
											return {
												id: offer.id,
												direction: 'in',
												title: itemsTitle(offer.items),
												who: offerFace(offer, devices, nearby),
												when: formatFileSize(
													offer.items.reduce((sum, i) => sum + i.size, 0)
												),
												status: t('incomingRequest.waiting'),
												onClick: review,
												actions: [
													{
														label: t('devices.askReview'),
														ariaLabel: `${t('devices.askReview')}: ${itemsTitle(offer.items)}`,
														onClick: review,
													},
												],
											}
										}),
									},
								]}
							/>
						)}
						<WaitingToSend sends={stuck} titled={false} />
						{attention.length > 0 && (
							<HistoryList
								groups={[{ entries: attention.map((r) => entryOf(r, true)) }]}
							/>
						)}
					</Section>
					<Section
						title={t('history.completed')}
						headingRef={completedHeading}
						empty={records && !completed.length && t('history.completedEmpty')}
					>
						<div ref={list}>
							<HistoryList groups={groups} />
						</div>
						{completed.length > shown && (
							<Button
								variant="secondary"
								className="self-center rounded-full"
								onClick={showOlder}
							>
								{t('history.showOlder')}
							</Button>
						)}
					</Section>
				</div>
			)}

			<ConfirmSheet
				open={!!stopping}
				onOpenChange={(o) => !o && setStopId(null)}
				title={t('history.stopTitle')}
				body={t('history.stopBody')}
				action={t('history.stop')}
				dismiss={t('history.keepGoing')}
				onConfirm={() => stopping && cancel(stopping.id)}
			/>
			<ConfirmSheet
				open={!!copies}
				onOpenChange={(o) => !o && setCopies(null)}
				title={t('history.copiesTitle')}
				body={t('history.copiesBody', {
					name: copies
						? peerOf({ recipients: copies.to }, devices, t).name
						: '',
				})}
				action={t('history.sendAgain')}
				onConfirm={() => copies && resend(copies.rec, copies.to)}
			/>
			<Drawer
				key={state?.externalLink}
				open={!!open || !!openRunning}
				onOpenChange={(o) => !o && setOpenId(null)}
			>
				{/* Show in folder takes Close's place, so the corner has it. */}
				<DrawerPopup showBar showCloseButton={arrived && !!folder}>
					{(open || openRunning) && <ExternalLinkTarget />}
					{openRunning && (
						<RunningDetails
							transfer={openRunning}
							who={runningPeer}
							results={recipientList(
								openRunning.recipients,
								openRunning.results,
								(key) => deliveryText(openRunning.results[key])
							)}
							onCancel={() => {
								setOpenId(null)
								stop(openRunning)
							}}
							onClose={() => setOpenId(null)}
						/>
					)}
					{open && arrived && (
						<TransferSheet
							title={t('history.received', {
								name: peerOf(open, devices, t).name,
							})}
							who={peerOf(open, devices, t)}
							item={itemsTitle(open.items)}
							value={100}
							done
							line={[
								statusOf(open, t),
								formatFileSize(open.items.reduce((sum, i) => sum + i.size, 0)),
								new Date(open.startedAtMs).toLocaleString(undefined, {
									dateStyle: 'medium',
									timeStyle: 'short',
								}),
							].join(' · ')}
							actions={
								<>
									{folder ? (
										<Button
											size="lg"
											variant="ghost"
											onClick={() => reveal(folder)}
										>
											{t('history.showInFolder')}
										</Button>
									) : (
										<Button
											size="lg"
											variant="ghost"
											onClick={() => setOpenId(null)}
										>
											{t('pairing.verification.close')}
										</Button>
									)}
									{revealPath && (
										<Button size="lg" onClick={() => reveal(revealPath)}>
											{revealLabel}
										</Button>
									)}
								</>
							}
						/>
					)}
					{open && !arrived && (
						<>
							<DrawerHeader>
								<DrawerTitle>{itemsTitle(open.items)}</DrawerTitle>
								<DrawerDescription>
									{statusOf(open, t)} ·{' '}
									{new Date(open.startedAtMs).toLocaleString(undefined, {
										dateStyle: 'medium',
										timeStyle: 'short',
									})}
								</DrawerDescription>
							</DrawerHeader>
							{openText && (
								<DrawerPanel className="flex flex-col items-start gap-3">
									<p className="max-h-60 w-full select-text overflow-auto whitespace-pre-wrap break-words rounded-2xl bg-muted/60 p-3 text-sm">
										{openText}
									</p>
									<CopyButton text={openText} label={t('history.copyText')} />
								</DrawerPanel>
							)}
							{recipientList(
								open.recipients,
								open.results,
								(key) => recipientText(open, key),
								(to, name) => recoverButton(open, to, name)
							)}
							{resultsOf(open).some((r) => r.delivery === 'holderSays') && (
								<p className="m-0 px-6 pb-4 text-muted-foreground text-sm">
									{t('history.holderSays')}
								</p>
							)}
							{keptUntil && (
								<DrawerPanel>
									<p className="text-muted-foreground text-sm">
										{t('history.keptUntil', { time: keptUntil })}
									</p>
								</DrawerPanel>
							)}
							{/* With several, each one's note is in the list. */}
							{open.recipients.length === 1 &&
								toCheck(open).map(({ to, note }) => (
									<DrawerPanel key={recipientKey(to)}>
										<p className="text-muted-foreground text-sm">
											{note ?? t('error.unconfirmed')}
										</p>
									</DrawerPanel>
								))}
							<DrawerFooter className="*:rounded-full">
								{keptUntil && (
									<Button size="lg" onClick={() => saveAgain(open.id)}>
										{t('receiveScreen.saveAgain')}
									</Button>
								)}
								{open.retries.to.length > 0 && (
									<Button
										size="lg"
										onClick={() => retryFailed(open, open.retries.to)}
									>
										{t('history.retryFailed')}
									</Button>
								)}
								{toCheck(open).some((c) => !c.inconclusive) && (
									<Button
										size="lg"
										variant={open.retries.to.length ? 'secondary' : 'default'}
										onClick={() => checkAll(open)}
									>
										{t('deliveryCheck.check')}
									</Button>
								)}
								{openAgainTo !== undefined && (
									<Button
										size="lg"
										onClick={() => sendAgain(open, openAgainTo)}
									>
										{t('history.sendAgain')}
									</Button>
								)}
								{revealPath && (
									<Button
										size="lg"
										variant="secondary"
										onClick={() => reveal(revealPath)}
									>
										{revealLabel}
									</Button>
								)}
								{open.needsAttention && (
									<Button
										size="lg"
										variant="secondary"
										onClick={() => handled(open)}
									>
										{t('history.handled')}
									</Button>
								)}
								<Button size="lg" variant="ghost" onClick={() => remove(open)}>
									{t('history.remove')}
								</Button>
								<Button
									size="lg"
									variant="ghost"
									onClick={() => setOpenId(null)}
								>
									{t('pairing.verification.close')}
								</Button>
							</DrawerFooter>
						</>
					)}
				</DrawerPopup>
			</Drawer>
		</ScreenShell>
	)
}
