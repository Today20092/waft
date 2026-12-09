import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { ContactList, type ContactRow } from '@/components/sections/ContactList'
import { devicesOfPerson } from '@/components/sections/devicesMap.logic'
import {
	FILES_GONE,
	HandButton,
	handOverStatus,
	heldStatus,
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
	// A standby copy beside a direct offer belongs to the Sending screen (ADR 0013).
	const sends = (useOutbox().data ?? []).filter((s) => !s.alongside)
	const devices = useContacts().data ?? []
	const [openId, setOpenId] = useState<string | null>(null)
	const settings = useSettings().data
	const navigate = useNavigate()
	const [dismissed, setDismissed] = useState(suggested)
	// Once: a send waits undelivered, no desktop of mine holds yet, and this
	// desktop can (decision 2). Phones and the browser have no holding settings.
	const thisDesktopIdle =
		!IS_WEB &&
		!IS_MOBILE &&
		!!settings &&
		!settings.holdForMyDevices &&
		!settings.holdForContacts
	const otherHolds = devices.some((d) => d.kind === 'myDevice' && d.holds)
	const suggest =
		!dismissed &&
		thisDesktopIdle &&
		!otherHolds &&
		sends.some((s) => s.state.kind === 'queued')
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
		const device = deviceOf(send)
		const handing =
			handOverStatus(send, devices, t) ??
			heldStatus(send, device?.name ?? '', devices, t)
		if (handing) return [handing, 'muted']
		if (send.state.kind === 'delivering')
			return [t('outboxScreen.sendingSoon'), 'muted']
		if (filesGone(send)) return [FILES_GONE, 'warning']
		if (send.state.kind === 'stale') return [t('outboxScreen.stale'), 'warning']
		if (send.note) return [send.note, 'warning']
		const count = deviceCount(send)
		return [
			waitingStatus(
				send.wake,
				device?.name ?? '',
				count,
				device?.deviceKind,
				t
			),
			// With more devices it says it goes to the first online, no warning.
			send.wake === 'noAnswer' && count <= 1 ? 'warning' : 'muted',
		]
	}
	/**
	 * How many of the person's devices may take it (#129): not the ones that
	 * only hold for them, as the core counts (`person_reach`).
	 */
	const deviceCount = (send: OutboxEntry) =>
		devicesOfPerson(
			devices.filter((d) => !d.blocked),
			send.contact
		).filter((d) => d.id === send.contact || !d.holds).length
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
	// Stopped because its files are gone: trying again can't send it.
	const filesGone = (send: OutboxEntry) =>
		send.state.kind === 'stale' && send.note === FILES_GONE
	/** What Discard does, answered before it's pressed. */
	const discardHint = (send: OutboxEntry) => {
		const name = deviceOf(send)?.name ?? ''
		if (send.state.kind === 'delivering')
			return t('outboxScreen.discardSending')
		if (send.state.kind === 'copying')
			return t('outboxScreen.discardCopying', {
				name,
				holder: send.state.holderName,
			})
		if (filesGone(send)) return t('outboxScreen.discardGone')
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
									navigate('/devices#holding')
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
								{open.state.kind === 'stale' && !filesGone(open) && (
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
