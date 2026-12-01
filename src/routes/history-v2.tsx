import { useMemo } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import {
	type HistoryEntry,
	HistoryList,
} from '@/components/sections/HistoryList'
import { StatusNotice } from '@/components/sections/StatusNotice'
import {
	type Contact,
	type HistoryEntry as HistoryRecord,
	type TransferOutcome,
	useContacts,
	useHistory,
} from '@/core'
import { useTranslation } from '@/i18n'
import { itemsTitle, toFace } from '@/lib/format'

const tones = {
	completed: 'success',
	failed: 'error',
	cancelled: 'muted',
} as const satisfies Record<TransferOutcome['kind'], HistoryEntry['tone']>

const statusKeys = {
	completed: 'history.status.completed',
	failed: 'history.status.failed',
	cancelled: 'history.status.cancelled',
} as const

/** Who a finished transfer was with, as a face. */
function peerOf(
	record: HistoryRecord,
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
	return { name: t('history.row.unknownDevice') }
}

export function HistoryPage2() {
	const { t } = useTranslation()
	const { data: records, error } = useHistory()
	const devices = useContacts().data ?? []
	// TODO(waft): open a received file's folder, and resend a stopped send, from its row.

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
				status: t(statusKeys[rec.outcome.kind]),
				tone: tones[rec.outcome.kind],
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
			{records && groups.length === 0 ? (
				<StatusNotice tone="info" title={t('history.empty.title')}>
					{t('history.empty.description')}
				</StatusNotice>
			) : (
				<HistoryList groups={groups} />
			)}
		</ScreenShell>
	)
}
