import { useMemo, useState } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import {
	type HistoryEntry,
	HistoryList,
} from '@/components/sections/HistoryList'
import { RecipientProgress } from '@/components/sections/RecipientProgress'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { toastManager } from '@/components/ui/toast'
import {
	type Contact,
	errorMessage,
	type HistoryEntry as HistoryRecord,
	type Recipient,
	type Route,
	type TransferOutcome,
	useClient,
	useContacts,
	useHistory,
	useTransfers,
} from '@/core'
import { type MessageKey, useTranslation } from '@/i18n'
import { itemsTitle, toFace } from '@/lib/format'
import { IS_ANDROID, IS_IOS, IS_WEB } from '@/lib/platform'

// Desktop shows a file in its folder; Android opens it (it has no "reveal").
const CAN_REVEAL = !IS_WEB && !IS_IOS

const tones = {
	completed: 'success',
	failed: 'error',
	cancelled: 'muted',
	expired: 'muted',
} as const satisfies Record<TransferOutcome['kind'], HistoryEntry['tone']>

const statusKeys = {
	completed: 'history.status.completed',
	failed: 'history.status.failed',
	cancelled: 'history.status.cancelled',
	expired: 'history.status.expired',
} as const

const routeKeys = {
	local: 'sendScreen.routeLocal',
	direct: 'sendScreen.routeDirect',
	relay: 'sendScreen.routeRelay',
} as const satisfies Record<Route, MessageKey>

/** Outcome, plus the route that carried most of it when one is known. */
function statusOf(
	rec: HistoryRecord,
	t: ReturnType<typeof useTranslation>['t']
) {
	const status = t(statusKeys[rec.outcome.kind])
	return rec.route ? `${status} · ${t(routeKeys[rec.route])}` : status
}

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

export function HistoryPage2() {
	const { t } = useTranslation()
	const { data: records, error } = useHistory()
	const devices = useContacts().data ?? []
	const client = useClient()
	// Receives (and sends started elsewhere) show here until they finish.
	const transfers = useTransfers()
	const running = Object.values(transfers)
		.filter((v) => !v.outcome)
		.sort((a, b) => b.startedAtMs - a.startedAtMs)
	const [openId, setOpenId] = useState<string | null>(null)
	const open = records?.find((r) => r.id === openId)
	const canResend = !!open?.sources.length
	const revealPath = CAN_REVEAL ? open?.savedTo : null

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

	const groups = useMemo(() => {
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
				status: t(statusKeys[rec.outcome.kind]),
				tone: tones[rec.outcome.kind],
				onClick: () => setOpenId(rec.id),
			}
			byDay.set(day, [...(byDay.get(day) ?? []), entry])
		}
		return [...byDay].map(([day, entries]) => ({ day, entries }))
	}, [records, devices, t])

	return (
		<ScreenShell title={t('history.title')} nav="history">
			{error && (
				<StatusNotice tone="error" title={t('history.loadFailed')}>
					{error}
				</StatusNotice>
			)}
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
											contact: peerOf(v, devices, t),
											value: v.total ? Math.floor((v.done / v.total) * 100) : 0,
											status: itemsTitle(v.items),
										},
									]}
								/>
							</div>
							<Button
								size="sm"
								variant="ghost"
								onClick={() => act(() => client.cancelTransfer(v.id))}
							>
								{t('sendScreen.cancel')}
							</Button>
						</div>
					))}
				</section>
			)}
			{records && groups.length === 0 && running.length === 0 ? (
				<StatusNotice tone="info" title={t('history.empty.title')}>
					{t('history.empty.description')}
				</StatusNotice>
			) : (
				<HistoryList groups={groups} />
			)}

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
							<DrawerFooter className="*:rounded-full">
								{canResend && (
									<Button
										size="lg"
										onClick={() => act(() => client.resend(open.id))}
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
											IS_ANDROID ? 'receiveScreen.open' : 'history.showInFolder'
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
