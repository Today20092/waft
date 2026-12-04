import { LinkIcon, QrCodeIcon, WifiHighIcon } from '@phosphor-icons/react'
import { motion } from 'motion/react'
import { useEffect, useRef, useState } from 'react'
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
	useNearby,
	useNearbyUnavailable,
	usePairWaiting,
} from '@/core'
import { useTranslation } from '@/i18n'
import { deviceLabel, toFace } from '@/lib/format'
import { inviteKind } from '@/lib/invite'
import { IS_MOBILE, IS_NEARBY_CAPABLE } from '@/lib/platform'
import { ContactFace } from './ContactFace'
import { ContactList } from './ContactList'
import { CopyButton } from './CopyButton'
import { InviteField } from './InviteField'
import { NearbyFallback } from './NearbyFallback'
import { VerificationSheet } from './PairRequestSheet'
import { SettingsList } from './SettingsList'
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
	const client = useClient()
	const contacts = useContacts().data
	const devices = contacts ?? []
	const [invite, setInvite] = useState<InviteLink | null>(null)
	// Set when a fallback button opened a tab, so its focus doesn't vanish.
	const [focusTab, setFocusTab] = useState(false)
	const trustDevice = (id: string, on: boolean) =>
		client.setContactTrusted(id, on)

	// Joining needs the host window open; open it while the sheet is up.
	useEffect(() => {
		if (!open) {
			known.current = null
			setAdded(null)
			return
		}
		// The invite link is the QR code; its short code is for typing in person.
		client.createInviteLink().then(setInvite, () => setInvite(null))
	}, [open, client])

	// A code works for 10 minutes; swap in a fresh one before the shown one stops working.
	useEffect(() => {
		if (!open || !invite?.expiresAtMs) return
		const timer = setTimeout(
			() => client.createInviteLink().then(setInvite, () => setInvite(null)),
			Math.max(invite.expiresAtMs - Date.now() - 5_000, 0)
		)
		return () => clearTimeout(timer)
	}, [open, invite, client])

	// A device that appears while the sheet is open is the one just added. The
	// snapshot waits for the list to load, or every loaded contact would look new
	// (and, with `mine`, be trusted).
	useEffect(() => {
		if (!open || !contacts) return
		if (!known.current) {
			known.current = new Set(contacts.map((d) => d.id))
			return
		}
		const fresh = contacts.find((d) => !known.current?.has(d.id))
		if (!fresh) return
		known.current.add(fresh.id)
		setAdded(fresh.id)
		if (mine) {
			void client.setContactKind(fresh.id, 'myDevice').catch(() => {})
			void client.setContactTrusted(fresh.id, true).catch(() => {})
		}
	}, [open, contacts, mine, client])

	const addedDevice = devices.find((d) => d.id === added)

	// Shared by the code and link fields: a link carries its own address, a code is looked up.
	const pairWith = async (entered: string) => {
		await (inviteKind(entered) === 'link'
			? client.pairByLink(entered)
			: client.pairByCode(entered))
	}

	const qr = (
		<>
			{invite ? (
				<>
					<ShareLink
						url={invite.url}
						note={t(mine ? 'contacts.add.deviceNote' : 'contacts.add.qrNote')}
					/>
					<section className="flex flex-col gap-2 rounded-3xl bg-muted/60 p-4">
						<div className="flex items-center justify-between gap-3">
							<div className="min-w-0">
								<p className="text-muted-foreground text-xs">
									{t('contacts.add.codeTitle')}
								</p>
								<p
									className="font-mono text-2xl tracking-widest"
									translate="no"
								>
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
				</>
			) : (
				<StatusNotice tone="warning" title={t('contacts.add.noCode')} />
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
						<>
							<div className="flex justify-center py-2">
								<ContactFace contact={toFace(addedDevice)} size={80} />
							</div>
							<SettingsList
								rows={[
									{
										kind: 'toggle',
										label: t('contacts.acceptWithoutAsking'),
										on: addedDevice.trusted,
										onChange: (on) =>
											void trustDevice(addedDevice.id, on).catch(() => {}),
									},
								]}
							/>
						</>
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
								className="flex flex-col gap-4"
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
									<LinkTab onSent={() => onOpenChange(false)} />
								)}
								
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
	const buttons = useRef(new Map<Tab, HTMLButtonElement>())
	useEffect(() => {
		if (focusSelected) buttons.current.get(tab)?.focus()
	}, [tab, focusSelected])
	const tabs = [
		['qr', t('contacts.add.tabQr'), QrCodeIcon],
		['nearby', t('contacts.add.tabNearby'), WifiHighIcon],
		['link', t('contacts.add.tabLink'), LinkIcon],
	] as const
	return (
		<div className="flex gap-1 rounded-full bg-muted p-1">
			{tabs.map(([k, label, Icon]) => (
				<button
					key={k}
					ref={(el) => {
						if (el) buttons.current.set(k, el)
					}}
					type="button"
					aria-pressed={k === tab}
					onClick={() => onChange(k)}
					className="relative isolate flex flex-1 items-center justify-center gap-1.5 rounded-full py-1.5 text-muted-foreground text-sm transition-colors aria-pressed:font-medium aria-pressed:text-foreground"
				>
					{/* The thumb slides to the picked tab instead of jumping. */}
					{k === tab && (
						<motion.span
							aria-hidden
							layoutId="add-contact-tab"
							className="absolute inset-0 -z-10 rounded-full bg-background shadow-sm"
						/>
					)}
					<Icon className="size-4" />
					{label}
				</button>
			))}
		</div>
	)
}

/** One-time 10-minute invite links; both sides confirm before pairing. */
function LinkTab({ onSent }: { onSent: () => void }) {
	const { t } = useTranslation()
	const [link, setLink] = useState<string | null>(null)
	const [busy, setBusy] = useState(false)
	const client = useClient()

	const create = async () => {
		setBusy(true)
		try {
			setLink((await client.createInviteLink()).url)
		} catch (error) {
			toastManager.add({
				title: t('contacts.failed'),
				description: errorMessage(error),
				type: 'error',
			})
		} finally {
			setBusy(false)
		}
	}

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
				<ShareLink url={link} note={t('contacts.add.linkNote')} />
			) : (
				<Button
					className="rounded-full"
					disabled={busy}
					onClick={() => void create()}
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
					// LocalSend devices take sends but can't be paired: no Add.
					if (d.app === 'localSend')
						return {
							contact: { name },
							status: t('contacts.add.localSendNote'),
							badge: t('nearby.localSend'),
						}
					return {
						contact: {
							name,
							photo: d.photo ?? undefined,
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
