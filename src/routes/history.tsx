import { useEffect, useState } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { ConfirmSheet } from '@/components/sections/ConfirmSheet'
import { CopyButton } from '@/components/sections/CopyButton'
import {
	type HistoryEntry,
	HistoryList,
	toneText,
} from '@/components/sections/HistoryList'
import { HoldingForOthers } from '@/components/sections/HoldingForOthers'
import { RecipientProgress } from '@/components/sections/RecipientProgress'
import { StatusNotice } from '@/components/sections/StatusNotice'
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
	useClient,
	useContacts,
	useHistory,
	useOutbox,
	useTransfers,
} from '@/core'
import { waitingSends } from '@/hooks/useActivity'
import { useDeliveryCheck } from '@/hooks/useDeliveryCheck'
import { useKeptDownload } from '@/hooks/useKeptDownload'
import { isFilesGone } from '@/hooks/useSender'
import { useTranslation } from '@/i18n'
import { deliveryText, outcomeText, outcomeTone } from '@/i18n/outcome'
import { saveAgain } from '@/lib/browser-save'
import {
	asksBeforeStop,
	itemsTitle,
	percent,
	pickId,
	routeLabel,
	routeStatus,
	toFace,
} from '@/lib/format'
import { IS_ANDROID, IS_IOS, IS_WEB } from '@/lib/platform'
import { OutboxTracker, outboxRow } from '@/lib/send-lifecycle'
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
	// A browser's receive: saved where it says, or only handed to its downloads.
	if (IS_WEB && rec.savedTo) return t('history.savedTo', { name: rec.savedTo })
	if (Object.values(rec.results).some((r) => r.delivery === 'received'))
		return t('history.downloadRequested')
	if (rec.alreadyHere) return t('notify.alreadyHere')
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

/** A row sent again from here: how that is going, shown on the row. */
interface Resent {
	transfer?: string
	/** The Outbox entry it waits in, for someone offline. */
	queued?: string
	missing?: number
	error?: string
	filesGone?: boolean
}

/** Declined or failed for someone: Send again sits on the row, not only in the sheet. */
const missedBySomeone = (rec: HistoryRecord) =>
	rec.direction === 'send' &&
	rec.sources.length > 0 &&
	(rec.missed.length > 0 || rec.outcome.kind === 'failed')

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
	return { name: record.peerName ?? t('history.row.unknownDevice') }
}

export function HistoryPage() {
	const { t } = useTranslation()
	const { data: records, error } = useHistory()
	const devices = useContacts().data ?? []
	const client = useClient()
	const navigate = useNavigate()
	const outbox = useOutbox().data
	const waiting = waitingSends(outbox).length
	// An Outbox entry a Send again queued: once it leaves, its own History row takes over.
	const [tracker] = useState(() => new OutboxTracker())
	tracker.observe(outbox ?? [])
	const leftOutbox = (id: string | undefined) => tracker.left(id, outbox ?? [])
	// Receives (and sends started elsewhere) show here until they finish.
	const transfers = useTransfers()
	const running = Object.values(transfers)
		.filter((v) => !v.outcome)
		.sort((a, b) => b.startedAtMs - a.startedAtMs)
	const [openId, setOpenId] = useState<string | null>(null)
	// From a notification: the row it was about.
	const { state } = useLocation()
	useEffect(() => {
		if (state?.row) setOpenId(state.row)
	}, [state])
	const [stopId, setStopId] = useState<string | null>(null)
	const stopping = running.find((v) => v.id === stopId)
	const cancel = (id: string) => act(() => client.cancelTransfer(id))
	const [resent, setResent] = useState<Record<string, Resent>>({})
	const sender = useSenderContext()
	const delivery = useDeliveryCheck()
	/** Sent whole but never confirmed: worth asking before a second copy. */
	const toCheck = (rec: HistoryRecord) =>
		rec.direction === 'send'
			? rec.recipients.flatMap((to) => {
					const check = delivery.of(rec.id, to, rec.results[recipientKey(to)])
					return check ? [{ to, ...check }] : []
				})
			: []
	const checkAll = (rec: HistoryRecord) => {
		for (const c of toCheck(rec))
			if (!c.inconclusive) void delivery.check(rec.id, c.to)
	}
	const open = records?.find((r) => r.id === openId)
	const canResend = !!open?.sources.length
	const revealPath = CAN_REVEAL ? open?.savedTo : null
	const openText = open && textOf(open)
	const keptUntil = useKeptDownload(open?.id)

	/** What one recipient got; while it waits, where, and on whose desktop. */
	const recipientText = (rec: HistoryRecord, key: string) => {
		const result = rec.results[key]
		const id = rec.queued.find(([to]) => recipientKey(to) === key)?.[1]
		const entry = outbox?.find((e) => e.id === id)
		if (entry) return outboxRow(entry, devices, t).status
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

	const sendAgain = (rec: HistoryRecord) => {
		setOpenId(null)
		const set = (state: Resent) => setResent((r) => ({ ...r, [rec.id]: state }))
		set({})
		client.resend(rec.id, null).then(
			({ transfer, queued, missing }) =>
				set({
					transfer: transfer ?? undefined,
					queued: queued[0]?.id,
					missing: missing.length || undefined,
				}),
			(error) =>
				set({
					error: errorMessage(error),
					filesGone: isFilesGone(error),
				})
		)
	}

	/** The files are gone: pick new ones, with the same people chosen. */
	const pickAgain = async (rec: HistoryRecord) => {
		sender.reset()
		if (!(await sender.pickFiles()).length) return
		navigate('/', { state: { sendTo: rec.sendAgainTo.map(pickId) } })
	}

	// Not memoised: each row's Send again reads the latest state.
	const groups = (() => {
		const byDay = new Map<string, HistoryEntry[]>()
		for (const rec of records ?? []) {
			const at = new Date(rec.startedAtMs)
			const day = at.toLocaleDateString(undefined, { dateStyle: 'medium' })
			const entry: HistoryEntry = {
				id: rec.id,
				direction: rec.direction === 'receive' ? 'in' : 'out',
				title: itemsTitle(rec.items),
				who: peerOf(rec, devices, t),
				when: at.toLocaleTimeString(undefined, { timeStyle: 'short' }),
				// The route ("On local network") is detail; the sheet shows it.
				status: statusText(rec, t),
				tone: toneOf(rec),
				onClick: () => setOpenId(rec.id),
			}
			const name = peerOf({ recipients: rec.sendAgainTo }, devices, t).name
			const again = resent[rec.id]
			const next = again?.transfer ? transfers[again.transfer] : undefined
			const sendAgainAction = {
				label: t('history.sendAgain'),
				ariaLabel: t('sendScreen.sendAgainTo', { name }),
				onClick: () => sendAgain(rec),
			}
			if (again?.filesGone) {
				entry.status = t('sendScreen.filesGone')
				entry.tone = 'error'
				entry.action = {
					label: t('sendScreen.pickAgain'),
					ariaLabel: t('sendScreen.pickAgainFor', { name }),
					onClick: () => void pickAgain(rec),
				}
			} else if (again?.error) {
				entry.status = again.error
				entry.tone = 'error'
				entry.action = sendAgainAction
			} else if (
				again &&
				(again.transfer ? !next?.outcome : !leftOutbox(again.queued))
			) {
				// Sent again: the row follows it until it ends, then the new row takes over.
				// A live transfer decides that; a queued-only send ends when it leaves the Outbox.
				entry.tone = 'muted'
				entry.status = again.missing
					? t('sendScreen.someFilesGone', { count: again.missing })
					: again.queued && !again.transfer
						? t('outboxScreen.waitingOnline')
						: next?.done
							? `${percent(next.done, next.total)}%`
							: t('sendScreen.asking')
			} else {
				const checks = toCheck(rec)
				if (checks.some((c) => !c.inconclusive))
					entry.action = {
						label: t('deliveryCheck.check'),
						ariaLabel: t('deliveryCheck.checkWith', {
							name: peerOf({ recipients: checks.map((c) => c.to) }, devices, t)
								.name,
						}),
						onClick: () => checkAll(rec),
					}
				else if (missedBySomeone(rec)) entry.action = sendAgainAction
				const note = checks.find((c) => c.note)?.note
				if (note) entry.status = note
			}
			const text = rec.direction === 'receive' ? textOf(rec) : null
			if (text && !entry.action)
				entry.action = {
					label: t('history.copyText'),
					ariaLabel: t('history.copyText'),
					onClick: () => copy(text),
				}
			byDay.set(day, [...(byDay.get(day) ?? []), entry])
		}
		return [...byDay].map(([day, entries]) => ({ day, entries }))
	})()

	return (
		<ScreenShell title={t('history.title')} nav="history">
			{error && (
				<StatusNotice tone="error" title={t('history.loadFailed')}>
					{error}
				</StatusNotice>
			)}
			<p role="status" className="sr-only">
				{delivery.said}
			</p>
			{running.length > 0 && (
				<section className="flex flex-col gap-3">
					<h2 className="px-1 font-medium text-muted-foreground text-xs">
						{t('history.inProgress')}
					</h2>
					{running.map((v) => (
						<div
							key={v.id}
							className="flex items-center gap-2 rounded-3xl bg-muted/60 p-3"
						>
							<div className="min-w-0 flex-1">
								<RecipientProgress
									recipients={[
										{
											id: v.id,
											contact: peerOf(v, devices, t),
											value: percent(v.done, v.total),
											status: v.items.length
												? itemsTitle(v.items)
												: t('receiver.connectingToSender'),
											// Its own line: the row is narrow, and the name would cut it off.
											hint: routeStatus(v),
										},
									]}
								/>
							</div>
							<Button
								size="sm"
								variant="ghost"
								onClick={() =>
									asksBeforeStop(v) ? setStopId(v.id) : cancel(v.id)
								}
							>
								{t('sendScreen.cancel')}
							</Button>
						</div>
					))}
				</section>
			)}
			{/* The Outbox has no tab (ADR 0014): its sends wait here, below what's
			    running; on desktops, what this one holds for others follows. */}
			<WaitingToSend />
			<HoldingForOthers />
			{records && groups.length === 0 && running.length === 0 && !waiting ? (
				<StatusNotice tone="info" title={t('history.empty.title')}>
					{t('history.empty.description')}
				</StatusNotice>
			) : (
				<HistoryList groups={groups} />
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
			<Drawer open={!!open} onOpenChange={(o) => !o && setOpenId(null)}>
				<DrawerPopup showBar>
					{open && (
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
							{resultsOf(open).length > 1 && (
								<DrawerPanel>
									<ul className="flex flex-col gap-2 text-sm">
										{open.recipients.map((to) => {
											const key = recipientKey(to)
											const result = open.results[key]
											return (
												result && (
													<li key={key} className="flex justify-between gap-3">
														<span className="min-w-0 truncate">
															{peerOf({ recipients: [to] }, devices, t).name}
														</span>
														<span
															className={cn(
																'max-w-2/3 shrink-0 text-end',
																toneText[outcomeTone([result])]
															)}
														>
															{recipientText(open, key)}
														</span>
													</li>
												)
											)
										})}
									</ul>
								</DrawerPanel>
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
							{toCheck(open).map(({ to, note }) => (
								<DrawerPanel key={recipientKey(to)}>
									<p className="text-muted-foreground text-sm">
										{toCheck(open).length > 1 &&
											`${peerOf({ recipients: [to] }, devices, t).name}: `}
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
								{toCheck(open).some((c) => !c.inconclusive) && (
									<Button size="lg" onClick={() => checkAll(open)}>
										{t('deliveryCheck.check')}
									</Button>
								)}
								{canResend && (
									<Button
										size="lg"
										variant={
											toCheck(open).some((c) => !c.inconclusive)
												? 'secondary'
												: 'default'
										}
										onClick={() => sendAgain(open)}
									>
										{t('history.sendAgain')}
									</Button>
								)}
								{revealPath && (
									<Button
										size="lg"
										variant="secondary"
										onClick={() => act(() => client.revealInFolder(revealPath))}
									>
										{t(
											IS_ANDROID
												? 'receiveScreen.open'
												: IS_IOS
													? 'receiveScreen.showInFiles'
													: 'history.showInFolder'
										)}
									</Button>
								)}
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
