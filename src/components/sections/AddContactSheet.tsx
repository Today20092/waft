import { LinkIcon, QrCodeIcon, WifiHighIcon } from '@phosphor-icons/react'
import { motion } from 'motion/react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { toastManager } from '@/components/ui/toast'
import {
	errorMessage,
	type InviteLink,
	useClient,
	useContacts,
	useCoreEvents,
	useNearby,
	useNearbyUnavailable,
	usePairWaiting,
} from '@/core'
import { useTranslation } from '@/i18n'
import { deviceLabel, nearbyAppName, toFace } from '@/lib/format'
import { inviteKind } from '@/lib/invite'
import { IS_MOBILE, IS_NEARBY_CAPABLE } from '@/lib/platform'
import { cn } from '@/lib/utils'
import { ContactFace } from './ContactFace'
import { ContactList } from './ContactList'
import { CopyButton } from './CopyButton'
import { InviteField } from './InviteField'
import { NearbyFallback } from './NearbyFallback'
import { VerificationSheet } from './PairRequestSheet'
import { Segmented } from './Segmented'
import { ShareLink } from './ShareLink'
import { StatusNotice } from './StatusNotice'
import { Waiting } from './Waiting'

type Tab = 'qr' | 'nearby' | 'link'

/** Add a contact (My QR / Nearby / Link) or, with `mine`, add one of my own devices. */
export function AddContactSheet({
	open,
	onOpenChange,
	mine = false,
}: {
	open: boolean
	onOpenChange: (open: boolean) => void
	mine?: boolean
}) {
	const { t } = useTranslation()
	const [tab, setTab] = useState<Tab>('qr')
	const [added, setAdded] = useState<string | null>(null)
	const known = useRef<Set<string> | null>(null)
	// Devices that paired here while the sheet is open, from either side.
	const [paired, setPaired] = useState<ReadonlySet<string>>(new Set())
	const pairedWith = (id: string) => setPaired((ids) => new Set(ids).add(id))
	useCoreEvents((event) => {
		if (!open) return
		if (event.kind === 'pairRequest' || event.kind === 'pairWaiting')
			pairedWith(event.data.deviceId)
	})
	const client = useClient()
	const contacts = useContacts().data
	const devices = contacts ?? []
	const [invite, setInvite] = useState<InviteLink | null>(null)
	const inviteRequest = useRef(0)
	// Why the last invite failed (a browser waits for its relay and can time out); null while one is on its way.
	const [inviteError, setInviteError] = useState<string | null>(null)
	// Set when a fallback button opened a tab, so its focus doesn't vanish.
	const [focusTab, setFocusTab] = useState(false)

	const makeInvite = useCallback(() => {
		const request = ++inviteRequest.current
		setInviteError(null)
		client.createInviteLink().then(
			(next) => {
				if (request === inviteRequest.current) setInvite(next)
			},
			(e) => {
				if (request !== inviteRequest.current) return
				setInvite(null)
				setInviteError(errorMessage(e))
			}
		)
	}, [client])

	// Joining needs the host window open; open it while the sheet is up.
	useEffect(() => {
		if (!open) {
			inviteRequest.current++
			setInvite(null)
			known.current = null
			setAdded(null)
			setPaired(new Set())
			return
		}
		// The invite link is the QR code; its short code is for typing in person.
		makeInvite()
	}, [open, makeInvite])

	// A code works for 10 minutes; swap in a fresh one before the shown one stops working.
	useEffect(() => {
		if (!open || !invite?.expiresAtMs) return
		const timer = setTimeout(
			makeInvite,
			Math.max(invite.expiresAtMs - Date.now() - 5_000, 0)
		)
		return () => clearTimeout(timer)
	}, [open, invite, makeInvite])

	// A new contact that paired here is the one just added. Others can arrive
	// meanwhile, synced from my other devices or introduced by a contact: they
	// weren't added here, and with `mine` must not be asked to be my device (#726).
	useEffect(() => {
		if (!open || !contacts) return
		if (!known.current) {
			known.current = new Set(contacts.map((d) => d.id))
			return
		}
		const fresh = contacts.find(
			(d) => !known.current?.has(d.id) && paired.has(d.id)
		)
		if (!fresh) return
		known.current.add(fresh.id)
		setAdded(fresh.id)
		if (mine) void client.setContactKind(fresh.id, 'myDevice').catch(() => {})
	}, [open, contacts, paired, mine, client])

	const addedDevice = devices.find((d) => d.id === added)

	// Shared by the code and link fields: a link carries its own address, a code is looked up.
	const pairWith = async (entered: string) => {
		const contact = await (inviteKind(entered) === 'link'
			? client.pairByLink(entered)
			: client.pairByCode(entered))
		pairedWith(contact.id)
	}

	const qr = (
		<>
			{invite ? (
				<>
					<ShareLink
						url={invite.url}
						note={t(mine ? 'contacts.add.deviceNote' : 'contacts.add.qrNote')}
					/>
					{/* No code where it can't be found: a browser has no local network. */}
					{invite.code && (
						<section className="flex flex-col gap-2 rounded-3xl bg-muted/60 p-4">
							<div className="flex items-center justify-between gap-3">
								<div className="min-w-0">
									<p className="text-muted-foreground text-xs">
										{t('contacts.add.codeTitle')}
									</p>
									<p className="break-words font-mono text-xl" translate="no">
										{invite.code}
									</p>
								</div>
								<CopyButton
									text={invite.code}
									label={t('contacts.add.copyCode')}
								/>
							</div>
							<p className="text-muted-foreground text-xs">
								{t('contacts.add.codeNote')}
							</p>
						</section>
					)}
				</>
			) : inviteError ? (
				<StatusNotice
					tone="warning"
					title={t('contacts.add.noCode')}
					action={
						<Button size="sm" variant="outline" onClick={makeInvite}>
							{t('contacts.add.retryCode')}
						</Button>
					}
				>
					{inviteError}
				</StatusNotice>
			) : (
				// As tall as the code that replaces it, so the sheet opens at its size.
				<div
					className={cn(
						'flex flex-col justify-center',
						IS_NEARBY_CAPABLE ? 'min-h-108' : 'min-h-76'
					)}
				>
					<Waiting title={t('contacts.add.makingCode')} />
				</div>
			)}
			<InviteField
				onPair={pairWith}
				exclude={invite ? [invite.code, invite.url] : []}
			/>
		</>
	)

	return (
		<Drawer open={open} onOpenChange={onOpenChange}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>
						{addedDevice
							? t(mine ? 'contacts.add.deviceAdded' : 'contacts.add.added', {
									name: addedDevice.name,
								})
							: t(mine ? 'contacts.addDevice' : 'contacts.add.title')}
					</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel className="flex flex-col gap-4">
					{addedDevice ? (
						<div className="flex justify-center py-2">
							<ContactFace contact={toFace(addedDevice)} size={80} />
						</div>
					) : mine ? (
						qr
					) : (
						<>
							<AddTabs
								tab={tab}
								focusSelected={focusTab}
								onChange={(next) => {
									setTab(next)
									setFocusTab(false)
								}}
							/>
							{/* Each tab's content rises in, so it visibly belongs to the tab just picked. */}
							<motion.div
								key={tab}
								initial={{ opacity: 0, y: 8 }}
								animate={{ opacity: 1, y: 0 }}
								// One height for every tab, so the tabs stay under the finger.
								className={cn(
									'flex flex-col gap-4',
									IS_NEARBY_CAPABLE ? 'min-h-134' : 'min-h-101'
								)}
							>
								{tab === 'qr' && qr}
								{tab === 'nearby' && (
									<NearbyTab
										onSent={() => onOpenChange(false)}
										onFallback={(next) => {
											setTab(next)
											setFocusTab(true)
										}}
									/>
								)}
								{tab === 'link' && (
									<LinkTab
										invite={invite}
										error={inviteError}
										retry={makeInvite}
										onSent={() => onOpenChange(false)}
									/>
								)}
							</motion.div>
						</>
					)}
				</DrawerPanel>
				{addedDevice && (
					<DrawerFooter className="*:rounded-full">
						<Button size="lg" onClick={() => onOpenChange(false)}>
							{t('contacts.add.done')}
						</Button>
					</DrawerFooter>
				)}
			</DrawerPopup>
		</Drawer>
	)
}

function AddTabs({
	tab,
	focusSelected,
	onChange,
}: {
	tab: Tab
	/** The tab was chosen from a button that is gone now: put focus on it. */
	focusSelected: boolean
	onChange: (t: Tab) => void
}) {
	const { t } = useTranslation()
	const tabs = {
		qr: [t('contacts.add.tabQr'), QrCodeIcon],
		nearby: [t('contacts.add.tabNearby'), WifiHighIcon],
		link: [t('contacts.add.tabLink'), LinkIcon],
	} as const
	return (
		<Segmented
			value={tab}
			options={['qr', 'nearby', 'link'] as const}
			label={(k) => tabs[k][0]}
			icon={(k) => tabs[k][1]}
			focusSelected={focusSelected}
			onChange={onChange}
		/>
	)
}

/** One-time 10-minute invite links; both sides confirm before pairing. */
function LinkTab({
	invite,
	error,
	retry,
	onSent,
}: {
	invite: InviteLink | null
	error: string | null
	retry: () => void
	onSent: () => void
}) {
	const { t } = useTranslation()
	// A second invite would invalidate the spoken code on the QR tab.
	const [revealed, setRevealed] = useState(false)
	const link = revealed && invite?.url
	const client = useClient()

	// Throws to InviteField, which shows why under the field.
	const accept = async (entered: string) => {
		await (inviteKind(entered) === 'link'
			? client.pairByLink(entered)
			: client.pairByCode(entered))
		toastManager.add({ title: t('contacts.add.linkSent'), type: 'success' })
		onSent()
	}

	return (
		<>
			{link ? (
				<ShareLink
					url={link}
					note={t('contacts.add.linkNote')}
					expiresAtMs={invite?.expiresAtMs}
				/>
			) : error ? (
				<StatusNotice
					tone="warning"
					title={t('contacts.failed')}
					action={
						<Button
							onClick={() => {
								setRevealed(true)
								retry()
							}}
						>
							{t('contacts.add.retryCode')}
						</Button>
					}
				>
					{error}
				</StatusNotice>
			) : (
				<Button
					className="rounded-full"
					disabled={!invite}
					onClick={() => setRevealed(true)}
				>
					{t('contacts.add.createLink')}
				</Button>
			)}
			<InviteField onPair={accept} exclude={link ? [link] : []} />
		</>
	)
}

/** How long to look before offering another way to pair. */
const FIRST_SCAN_MS = 10_000

function NearbyTab({
	onSent,
	onFallback,
}: {
	onSent: () => void
	onFallback: (tab: Tab) => void
}) {
	const { t } = useTranslation()
	const client = useClient()
	const devices = useNearby().data ?? []
	const unavailableReason = useNearbyUnavailable()?.reason ?? null
	const [pending, setPending] = useState<{ id: string; name: string } | null>(
		null
	)
	const [hidden, setHidden] = useState(false)
	const [waiting, clearWaiting] = usePairWaiting()
	const [scanned, setScanned] = useState(false)
	// Set once you've confirmed the code; it stays up while they decide.
	const code =
		pending && waiting?.deviceId === pending.id ? waiting.code : undefined

	// Hold the empty state through the first scan so it doesn't flash.
	useEffect(() => {
		const id = setTimeout(() => setScanned(true), FIRST_SCAN_MS)
		return () => clearTimeout(id)
	}, [])

	if (!IS_NEARBY_CAPABLE || unavailableReason || devices.length === 0) {
		const blocked = !IS_NEARBY_CAPABLE
			? t('contacts.add.nearbyNotSupported')
			: unavailableReason
				? t('contacts.add.nearbyBlocked')
				: undefined
		if (!blocked && !scanned)
			return <Waiting title={t('contacts.add.nearbyScanning')} />
		const withCode = {
			label: t('contacts.add.pairWithCode'),
			onClick: () => onFallback('qr'),
		}
		const withLink = {
			label: t('contacts.add.shareInvite'),
			onClick: () => onFallback('link'),
		}
		return (
			<NearbyFallback
				blocked={blocked}
				details={
					IS_NEARBY_CAPABLE
						? unavailableReason
						: t('contacts.add.nearbyBrowserDetails')
				}
				scanning={!blocked}
				// Phones show a code to the person beside them; desktops share a link.
				primary={IS_MOBILE ? withCode : withLink}
				secondary={IS_MOBILE ? withLink : withCode}
			/>
		)
	}

	const add = async (endpointId: string, name: string) => {
		clearWaiting()
		setHidden(false)
		setPending({ id: endpointId, name })
		try {
			await client.requestNearbyPair(endpointId)
			onSent()
		} catch {
			toastManager.add({
				title: t('settings.devices.nearby.inviteFailed'),
				type: 'error',
			})
		} finally {
			setPending(null)
		}
	}

	return (
		<>
			<VerificationSheet
				target={code && !hidden ? pending : null}
				code={code}
				onClose={() => setHidden(true)}
			/>
			<ContactList
				rows={devices.map((d) => {
					const name = d.name || `${d.id.slice(0, 8)}…`
					// Other apps take sends but can't be paired: no Add.
					const app = nearbyAppName(d)
					if (app)
						return {
							contact: { name },
							status: t('contacts.add.localSendNote'),
							badge: app,
						}
					return {
						contact: {
							name,
							seed: d.id,
							device: deviceLabel(d.deviceKind),
						},
						status: t('contacts.add.onThisNetwork'),
						trailing: (
							<Button
								size="sm"
								className="rounded-full"
								disabled={pending != null}
								onClick={(e) => {
									e.stopPropagation()
									void add(d.id, name)
								}}
							>
								{t('contacts.add.add')}
							</Button>
						),
					}
				})}
			/>
			<p className="text-muted-foreground text-xs">
				{t('contacts.add.nearbyNote')}
			</p>
		</>
	)
}
