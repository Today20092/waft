import { useCallback, useState } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { TextShimmer } from '@/components/motion/text-shimmer'
import { ContactFace } from '@/components/sections/ContactFace'
import { HandButton, handHint } from '@/components/sections/HandToHolder'
import { SendRoute } from '@/components/sections/SendRoute'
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
	useSettings,
} from '@/core'
import { useWaitingSends } from '@/hooks/useActivity'
import { useTranslation } from '@/i18n'
import { markAnswered, wasAnswered } from '@/lib/answered'
import { toFace } from '@/lib/format'
import { IS_MOBILE, IS_WEB } from '@/lib/platform'
import { type OutboxRow, outboxRoute, outboxRow } from '@/lib/send-lifecycle'
import { cn } from '@/lib/utils'

const toneText = {
	muted: 'text-muted-foreground',
	warning: 'text-warning-foreground',
} satisfies Record<OutboxRow['tone'], string>

/** `/outbox` lands here: History scrolled to this section. */
export const WAITING_ID = 'waiting'

/**
 * History's "Waiting to send": sends waiting for a contact to come online.
 * The core delivers them by itself once the contact is reachable; here they
 * can be watched, handed to my desktop, tried again or discarded.
 */
export function WaitingToSend({
	sends: given,
	titled = true,
}: {
	/** The ones to show; every waiting send without it. */
	sends?: OutboxEntry[]
	/** Off where the section around it says what these are. */
	titled?: boolean
}) {
	const { t } = useTranslation()
	const client = useClient()
	const all = useWaitingSends()
	const sends = given ?? all
	const devices = useContacts().data ?? []
	const [openId, setOpenId] = useState<string | null>(null)
	const settings = useSettings().data
	const navigate = useNavigate()
	const { hash } = useLocation()
	const [dismissed, setDismissed] = useState(false)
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
		!wasAnswered('askedToHold', settings) &&
		thisDesktopIdle &&
		!otherHolds &&
		sends.some((s) => s.state.kind === 'queued')
	const hideSuggestion = () => {
		setDismissed(true)
		markAnswered(client, 'askedToHold')
	}

	const deviceOf = (send: OutboxEntry) =>
		devices.find((d) => d.id === send.contact)
	const what = (send: OutboxEntry) =>
		send.items.length === 1
			? (send.items[0]?.name ?? '')
			: t('sendScreen.items', { count: send.items.length })
	const rowOf = (send: OutboxEntry) => outboxRow(send, devices, t)
	/** A person's card names how many devices it may go to, not the one picked. */
	const faceOf = (d: Contact, { reach }: OutboxRow) =>
		reach > 1
			? { ...toFace(d), device: t('devices.count', { count: reach }) }
			: toFace(d)

	// One tap for every send an idle desktop of mine could take (#571).
	const [turnOnFailed, setTurnOnFailed] = useState('')
	const takeable = sends.filter((s) => rowOf(s).turnOn)
	const idle = takeable[0] && rowOf(takeable[0]).turnOn
	const takeableFor = [...new Set(takeable.map((s) => deviceOf(s)?.name ?? ''))]

	const open = sends.find((s) => s.id === openId)
	const openRow = open && rowOf(open)
	// The route shows where a held send is; its words add only what it can't.
	const heldPlainly = open?.state.kind === 'held' && !open.note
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
	const discardHint = (send: OutboxEntry, row: OutboxRow) => {
		const name = deviceOf(send)?.name ?? ''
		if (send.state.kind === 'delivering')
			return t('outboxScreen.discardSending')
		if (send.state.kind === 'copying')
			return t('outboxScreen.discardCopying', {
				name,
				holder: send.state.holderName,
			})
		if (row.filesGone) return t('outboxScreen.discardGone')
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
	/** The card's one action, beside it: hand it over, or try again. */
	const actionOf = (send: OutboxEntry, { handTo: to, canKeep }: OutboxRow) => {
		if (to)
			return (
				<HandButton
					holder={to}
					sends={[{ kind: 'queued', id: send.id }]}
					names={[deviceOf(send)?.name ?? '']}
				/>
			)
		if (canKeep)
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

	// In no one else's hands yet, a copy under way too.
	const here = sends.filter((s) => !['held', 'stale'].includes(s.state.kind))

	if (sends.length === 0) return null
	return (
		<section
			{...(titled && {
				id: WAITING_ID,
				ref: scrollHere,
				'aria-labelledby': 'waiting-title',
			})}
			className="flex scroll-mt-4 flex-col gap-3"
		>
			{titled && (
				<h3
					id="waiting-title"
					className="px-1 font-medium text-muted-foreground text-xs"
				>
					{t('history.waiting')}
				</h3>
			)}
			{here.length > 0 && (
				<p className="m-0 px-1 text-muted-foreground text-xs">
					{t('outboxScreen.waitsHere', { count: here.length })}
				</p>
			)}
			<ul className="flex flex-col gap-3">
				{sends.map((send) => {
					const row = rowOf(send)
					const d = deviceOf(send)
					const contact = d
						? faceOf(d, row)
						: { name: t('sender.unfinished.noDevice') }
					const action = actionOf(send, row)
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
									progress={row.progress}
								/>
								<span className="min-w-0 flex-1">
									<span className="block truncate font-medium text-sm">
										{what(send)}
									</span>
									<span className="block truncate text-muted-foreground text-xs">
										{contact.name}
										{contact.device && ` · ${contact.device}`}
									</span>
									<span
										className={cn(
											'mt-0.5 block text-xs tabular-nums',
											toneText[row.tone]
										)}
									>
										{row.shimmer ? (
											<TextShimmer as="span">{row.status}</TextShimmer>
										) : (
											row.status
										)}
									</span>
									{row.custody && (
										<span className="block text-muted-foreground text-xs">
											{row.custody}
										</span>
									)}
								</span>
							</button>
							{action && <div className="ms-auto shrink-0 pe-1">{action}</div>}
						</li>
					)
				})}
			</ul>
			{/* Below the sends: these come and go with other devices, and must not push a row. */}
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
								{t('setup.later')}
							</Button>
						</div>
					</div>
				</StatusNotice>
			)}
			{idle && (
				<div className="flex flex-col items-start gap-2 rounded-3xl bg-muted/60 p-4">
					<p
						role={turnOnFailed ? 'alert' : undefined}
						className="m-0 text-muted-foreground text-sm"
					>
						{turnOnFailed || handHint(idle, takeableFor, t, true)}
					</p>
					<HandButton
						holder={idle}
						sends={takeable.map((s) => ({ kind: 'queued', id: s.id }))}
						names={takeableFor}
						turnOn
						onTurnOnFailed={setTurnOnFailed}
					/>
				</div>
			)}

			<Drawer open={!!open} onOpenChange={(o) => !o && close()}>
				<DrawerPopup showBar>
					{open && openRow && (
						<>
							<DrawerHeader>
								<DrawerTitle>{what(open)}</DrawerTitle>
								<DrawerDescription>
									{new Date(open.createdAtMs).toLocaleString(undefined, {
										dateStyle: 'medium',
										timeStyle: 'short',
									})}
								</DrawerDescription>
							</DrawerHeader>
							<div className="flex flex-col gap-2 px-6 pb-4 text-muted-foreground text-sm *:m-0">
								<div className="pt-1 pb-2">
									<SendRoute
										stops={outboxRoute(open, devices, t)}
										label={t('devices.route.label', { what: what(open) })}
									/>
								</div>
								{!heldPlainly && (
									<p className={toneText[openRow.tone]}>{openRow.status}</p>
								)}
								{openRow.handTo && (
									<p>
										{t('handOver.hint', {
											holder: openRow.handTo.name,
											name: deviceOf(open)?.name ?? '',
										})}
									</p>
								)}
								{(openRow.custody || heldPlainly) && (
									<p>{openRow.custody ?? t('route.canClose')}</p>
								)}
								{/* The last line above Discard, which it is about. */}
								<p className="pt-2 text-xs">{discardHint(open, openRow)}</p>
							</div>
							<DrawerFooter className="*:rounded-full">
								{openRow.handTo && (
									<HandButton
										holder={openRow.handTo}
										sends={[{ kind: 'queued', id: open.id }]}
										names={[deviceOf(open)?.name ?? '']}
										size="lg"
									/>
								)}
								{openRow.canKeep && (
									<Button size="lg" onClick={() => keep(open)}>
										{t('outboxScreen.keepTrying')}
									</Button>
								)}
								{/* Beside the sheet's main action it steps back; alone it stays a button. */}
								<Button
									size="lg"
									variant={
										openRow.handTo || openRow.canKeep ? 'ghost' : 'outline'
									}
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
