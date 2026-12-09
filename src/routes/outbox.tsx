import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { ContactList, type ContactRow } from '@/components/sections/ContactList'
import { devicesOfPerson } from '@/components/sections/devicesMap.logic'
import {
	HandButton,
	handOverStatus,
	myHolder,
	waitingStatus,
} from '@/components/sections/HandToHolder'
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
	type OutboxEntry,
	useClient,
	useContacts,
	useOutbox,
	useSettings,
} from '@/core'
import { useTranslation } from '@/i18n'
import { toFace } from '@/lib/format'
import { IS_MOBILE, IS_WEB } from '@/lib/platform'

const SUGGESTED = 'waft.holdingSuggested'
const suggested = () => {
	try {
		return localStorage.getItem(SUGGESTED) === '1'
	} catch {
		return false
	}
}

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
	const settings = useSettings().data
	const navigate = useNavigate()
	const [dismissed, setDismissed] = useState(suggested)
	// Once: a send waits undelivered and a desktop of mine doesn't hold yet (decision 2).
	const thisDesktopIdle =
		!IS_WEB &&
		!IS_MOBILE &&
		!!settings &&
		!settings.holdForMyDevices &&
		!settings.holdForContacts
	const idleDesktop =
		thisDesktopIdle ||
		devices.some(
			(d) => d.kind === 'myDevice' && d.deviceKind === 'computer' && !d.holds
		)
	const suggest =
		!dismissed && idleDesktop && sends.some((s) => s.state.kind === 'queued')
	const hideSuggestion = () => {
		setDismissed(true)
		try {
			localStorage.setItem(SUGGESTED, '1')
		} catch {}
	}

	const deviceOf = (send: OutboxEntry) =>
		devices.find((d) => d.id === send.contact)
	const what = (send: OutboxEntry) =>
		send.items.length === 1
			? (send.items[0]?.name ?? '')
			: t('sendScreen.items', { count: send.items.length })
	// "Hand to Office PC" for a send still waiting here (ADR 0013).
	const holder = myHolder(devices)
	const handable = (send: OutboxEntry) =>
		holder && send.state.kind === 'queued' && holder.id !== send.contact
			? holder
			: undefined
	const statusOf = (send: OutboxEntry): [string, ContactRow['tone']] => {
		const handing = handOverStatus(send.state, devices, t)
		if (handing) return [handing, 'muted']
		if (send.state.kind === 'delivering')
			return [t('outboxScreen.sendingSoon'), 'muted']
		if (send.state.kind === 'stale') return [t('outboxScreen.stale'), 'warning']
		if (send.state.kind === 'held') {
			// Held although the contact shows online: the core says why.
			if (send.note) return [send.note, 'muted']
			return [
				send.state.copies[0]
					? t('outboxScreen.heldTwice', {
							holder: send.state.holderName,
							other: send.state.copies[0].holderName,
							name: deviceOf(send)?.name ?? '',
						})
					: t('outboxScreen.held', {
							holder: send.state.holderName,
							name: deviceOf(send)?.name ?? '',
						}),
				'muted',
			]
		}
		if (send.note) return [send.note, 'warning']
		const device = deviceOf(send)
		return [
			waitingStatus(
				send.wake,
				device?.name ?? '',
				deviceCount(send),
				device?.deviceKind,
				t
			),
			send.wake === 'noAnswer' ? 'warning' : 'muted',
		]
	}
	/** How many of the person's devices may take it (#129). */
	const deviceCount = (send: OutboxEntry) =>
		devicesOfPerson(
			devices.filter((d) => !d.blocked),
			send.contact
		).length
	/** A person's row names how many devices it may go to, not the one picked. */
	const faceOf = (d: Contact, send: OutboxEntry) => {
		const count = deviceCount(send)
		return count > 1
			? { ...toFace(d), device: t('devices.count', { count }) }
			: toFace(d)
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
	/** What Discard does, answered before it's pressed. */
	const discardHint = (send: OutboxEntry) => {
		const name = deviceOf(send)?.name ?? ''
		if (send.state.kind === 'delivering')
			return t('outboxScreen.discardSending')
		if (send.state.kind === 'held') {
			const holder = send.state.copies[0]
				? `${send.state.holderName}, ${send.state.copies[0].holderName}`
				: send.state.holderName
			return t('outboxScreen.discardHeld', { name, holder })
		}
		return t('outboxScreen.discardWaiting', { name })
	}
	const keep = (send: OutboxEntry) => {
		close()
		client.keepOutbox(send.id).catch(fail)
	}

	return (
		<ScreenShell title={t('outboxScreen.title')} back>
			{suggest && (
				<StatusNotice tone="info" title={t('outboxScreen.suggestTitle')}>
					<div className="flex flex-col gap-2">
						{t('outboxScreen.suggestBody')}
						<div className="flex gap-2">
							<Button
								size="sm"
								onClick={() => {
									hideSuggestion()
									navigate(thisDesktopIdle ? '/devices#holding' : '/devices')
								}}
							>
								{t('outboxScreen.suggestOpen')}
							</Button>
							<Button size="sm" variant="ghost" onClick={hideSuggestion}>
								{t('devices.decline')}
							</Button>
						</div>
					</div>
				</StatusNotice>
			)}
			{sends.length === 0 ? (
				<StatusNotice tone="info" title={t('outboxScreen.emptyTitle')}>
					{t('outboxScreen.emptyBody')}
				</StatusNotice>
			) : (
				<ContactList
					rows={sends.map((send) => {
						const [status, tone] = statusOf(send)
						const d = deviceOf(send)
						const to = handable(send)
						return {
							trailing: to && (
								<HandButton
									holder={to}
									sends={[{ kind: 'queued', id: send.id }]}
									names={[d?.name ?? '']}
								/>
							),
							id: send.id,
							contact: d
								? faceOf(d, send)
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
							<p className="m-0 px-6 text-muted-foreground text-sm">
								{handable(open)
									? t('handOver.hint', {
											holder: holder?.name ?? '',
											name: deviceOf(open)?.name ?? '',
										})
									: discardHint(open)}
							</p>
							<DrawerFooter className="*:rounded-full">
								{holder && handable(open) && (
									<HandButton
										holder={holder}
										sends={[{ kind: 'queued', id: open.id }]}
										names={[deviceOf(open)?.name ?? '']}
										size="lg"
									/>
								)}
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
