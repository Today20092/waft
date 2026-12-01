import { useState } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { ContactList, type ContactRow } from '@/components/sections/ContactList'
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
	errorMessage,
	type OutboxEntry,
	useClient,
	useContacts,
	useOutbox,
} from '@/core'
import { useTranslation } from '@/i18n'
import { toFace } from '@/lib/format'

/**
 * Sends waiting for a contact to come online. The core delivers them by itself
 * once the contact is reachable; here they can only be watched or discarded.
 */
export function OutboxPage() {
	const { t } = useTranslation()
	const client = useClient()
	const sends = useOutbox().data ?? []
	const devices = useContacts().data ?? []
	const [openId, setOpenId] = useState<string | null>(null)

	const deviceOf = (send: OutboxEntry) =>
		devices.find((d) => d.id === send.contact)
	const what = (send: OutboxEntry) =>
		send.items.length === 1
			? (send.items[0]?.name ?? '')
			: t('sendScreen.items', { count: send.items.length })
	const statusOf = (send: OutboxEntry): [string, ContactRow['tone']] => {
		if (send.state.kind === 'delivering')
			return [t('outboxScreen.sendingSoon'), 'muted']
		if (send.state.kind === 'stale') return [t('outboxScreen.stale'), 'warning']
		return [t('outboxScreen.waitingOnline'), 'muted']
	}

	const open = sends.find((s) => s.id === openId)
	const close = () => setOpenId(null)
	const fail = (error: unknown) =>
		toastManager.add({
			title: t('contacts.failed'),
			description: errorMessage(error),
			type: 'error',
		})
	const discard = (send: OutboxEntry) => {
		close()
		client.cancelOutbox(send.id).catch(fail)
	}
	const keep = (send: OutboxEntry) => {
		close()
		client.keepOutbox(send.id).catch(fail)
	}

	return (
		<ScreenShell title={t('outboxScreen.title')} back>
			{sends.length === 0 ? (
				<StatusNotice tone="info" title={t('outboxScreen.emptyTitle')}>
					{t('outboxScreen.emptyBody')}
				</StatusNotice>
			) : (
				<ContactList
					rows={sends.map((send) => {
						const [status, tone] = statusOf(send)
						const d = deviceOf(send)
						return {
							id: send.id,
							contact: d
								? toFace(d)
								: { name: t('sender.unfinished.noDevice') },
							status: `${what(send)} · ${status}`,
							tone,
							onClick: () => setOpenId(send.id),
						}
					})}
				/>
			)}

			<Drawer open={!!open} onOpenChange={(o) => !o && close()}>
				<DrawerPopup showBar>
					{open && (
						<>
							<DrawerHeader>
								<DrawerTitle>{what(open)}</DrawerTitle>
								<DrawerDescription>
									{statusOf(open)[0]} ·{' '}
									{new Date(open.createdAtMs).toLocaleString(undefined, {
										dateStyle: 'medium',
										timeStyle: 'short',
									})}
								</DrawerDescription>
							</DrawerHeader>
							<DrawerFooter className="*:rounded-full">
								{open.state.kind === 'stale' && (
									<Button size="lg" onClick={() => keep(open)}>
										{t('outboxScreen.keepTrying')}
									</Button>
								)}
								<Button
									size="lg"
									variant="secondary"
									onClick={() => discard(open)}
								>
									{t('sender.unfinished.discard')}
								</Button>
							</DrawerFooter>
						</>
					)}
				</DrawerPopup>
			</Drawer>
		</ScreenShell>
	)
}
