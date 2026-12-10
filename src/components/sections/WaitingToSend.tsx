import { useCallback, useState } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { TextShimmer } from '@/components/motion/text-shimmer'
import { ContactFace } from '@/components/sections/ContactFace'
import { reachOf } from '@/components/sections/devicesMap.logic'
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
import { waitingSends } from '@/hooks/useActivity'
import { useTranslation } from '@/i18n'
import { percent, toFace } from '@/lib/format'
import { IS_MOBILE, IS_WEB } from '@/lib/platform'
import { cn } from '@/lib/utils'

const SUGGESTED = 'waft.holdingSuggested'
const suggested = () => {
	try {
		return localStorage.getItem(SUGGESTED) === '1'
	} catch {
		return false
	}
}

type Tone = 'muted' | 'warning'
const toneText = {
	muted: 'text-muted-foreground',
	warning: 'text-warning-foreground',
} satisfies Record<Tone, string>

/** `/outbox` lands here: History scrolled to this section. */
export const WAITING_ID = 'waiting'

/**
 * History's "Waiting to send": sends waiting for a contact to come online.
 * The core delivers them by itself once the contact is reachable; here they
 * can be watched, handed to my desktop, tried again or discarded.
 */
export function WaitingToSend() {
	const { t } = useTranslation()
	const client = useClient()
	const sends = waitingSends(useOutbox().data)
	const devices = useContacts().data ?? []
	const [openId, setOpenId] = useState<string | null>(null)
	const settings = useSettings().data
	const navigate = useNavigate()
	const { hash } = useLocation()
	const [dismissed, setDismissed] = useState(suggested)
	// Opened from /outbox: bring the section into view once it first appears.
	const scrollHere = useCallback(
		(el: HTMLElement | null) => {
			if (el && hash === `#${WAITING_ID}`) el.scrollIntoView({ block: 'start' })
		},
		[hash]
	)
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
	const statusOf = (send: OutboxEntry): [string, Tone] => {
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
	const deviceCount = (send: OutboxEntry) =>
		reachOf(
			devices.filter((d) => !d.blocked),
			send.contact
		)
	/** A person's card names how many devices it may go to, not the one picked. */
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
			const holder = send.state.holderName
			const other = send.state.copies?.[0]?.holderName
			return other
				? t('outboxScreen.discardHeldTwice', { name, holder, other })
				: t('outboxScreen.discardHeld', { name, holder })
		}
		return t('outboxScreen.discardWaiting', { name })
	}
	const keep = (send: OutboxEntry) => {
		close()
		client.keepOutbox(send.id).catch(fail)
	}
	const canKeep = (send: OutboxEntry) =>
		send.state.kind === 'stale' && !filesGone(send)
	/** The card's one action, beside it: hand it over, or try again. */
	const actionOf = (send: OutboxEntry) => {
		const to = handable(send)
		if (to)
			return (
				<HandButton
					holder={to}
					sends={[{ kind: 'queued', id: send.id }]}
					names={[deviceOf(send)?.name ?? '']}
				/>
			)
		if (canKeep(send))
			return (
				<Button
					size="sm"
					variant="outline"
					className="rounded-full"
					onClick={() => keep(send)}
				>
					{t('outboxScreen.keepTrying')}
				</Button>
			)
		return undefined
	}

	if (sends.length === 0) return null
	return (
		<section
			id={WAITING_ID}
			ref={scrollHere}
			aria-labelledby="waiting-title"
			className="flex scroll-mt-4 flex-col gap-3"
		>
			<h2
				id="waiting-title"
				className="px-1 font-medium text-muted-foreground text-xs"
			>
				{t('history.waiting')}
			</h2>
			{suggest && (
				<StatusNotice tone="info" title={t('outboxScreen.suggestTitle')}>
					<div className="flex flex-col gap-2">
						{t('outboxScreen.suggestBody')}
						<div className="flex gap-2">
							<Button
								size="sm"
								onClick={() => {
									hideSuggestion()
									navigate('/settings/holding')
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
			<ul className="flex flex-col gap-3">
				{sends.map((send) => {
					const [status, tone] = statusOf(send)
					const d = deviceOf(send)
					const contact = d
						? faceOf(d, send)
						: { name: t('sender.unfinished.noDevice') }
					const state = send.state
					const action = actionOf(send)
					return (
						<li
							key={send.id}
							className="flex flex-wrap items-center gap-2 rounded-3xl bg-muted/60 p-2"
						>
							{/* The card opens its sheet; its action sits beside it, never inside. */}
							<button
								type="button"
								onClick={() => setOpenId(send.id)}
								className="flex min-w-0 grow basis-56 items-center gap-3 rounded-2xl p-1 text-left transition-colors hover:bg-muted active:bg-muted"
							>
								<ContactFace
									contact={contact}
									size={44}
									showLabel={false}
									progress={
										state.kind === 'copying'
											? percent(state.done, state.total)
											: undefined
									}
								/>
								<span className="min-w-0 flex-1">
									<span className="block truncate font-medium text-sm">
										{what(send)}
									</span>
									<span className="block truncate text-muted-foreground text-xs">
										{contact.name}
										{contact.device && ` · ${contact.device}`}
									</span>
									<span className={cn('mt-0.5 block text-xs', toneText[tone])}>
										{send.wake === 'waking' && state.kind === 'queued' ? (
											<TextShimmer as="span">{status}</TextShimmer>
										) : (
											status
										)}
									</span>
								</span>
							</button>
							{action && <div className="ms-auto shrink-0 pe-1">{action}</div>}
						</li>
					)
				})}
			</ul>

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
							<div className="flex flex-col gap-2 px-6 pb-4 text-muted-foreground text-sm *:m-0">
								{handable(open) && (
									<p>
										{t('handOver.hint', {
											holder: holder?.name ?? '',
											name: deviceOf(open)?.name ?? '',
										})}
									</p>
								)}
								<p>{discardHint(open)}</p>
							</div>
							<DrawerFooter className="*:rounded-full">
								{holder && handable(open) && (
									<HandButton
										holder={holder}
										sends={[{ kind: 'queued', id: open.id }]}
										names={[deviceOf(open)?.name ?? '']}
										size="lg"
									/>
								)}
								{canKeep(open) && (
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
		</section>
	)
}
