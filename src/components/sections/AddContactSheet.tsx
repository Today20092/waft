import {
	CopyIcon,
	LinkIcon,
	QrCodeIcon,
	WifiHighIcon,
} from '@phosphor-icons/react'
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
import { Input } from '@/components/ui/input'
import { toastManager } from '@/components/ui/toast'
import {
	errorMessage,
	useClient,
	useContacts,
	useNearby,
	useNearbyUnavailable,
	usePairWaiting,
} from '@/core'
import { useTranslation } from '@/i18n'
import { copyText, deviceLabel, toFace } from '@/lib/format'
import { IS_MOBILE, IS_NEARBY_CAPABLE } from '@/lib/platform'
import { ContactFace } from './ContactFace'
import { ContactList } from './ContactList'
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
	const [joinCode, setJoinCode] = useState('')
	const [added, setAdded] = useState<string | null>(null)
	const known = useRef<Set<string> | null>(null)
	const client = useClient()
	const devices = useContacts().data ?? []
	const [invite, setInvite] = useState<{ url: string; code: string } | null>(
		null
	)
	// Set when a fallback button opened a tab, so its focus doesn't vanish.
	const [focusTab, setFocusTab] = useState(false)
	const [joining, setJoining] = useState(false)
	const trustDevice = (id: string, on: boolean) =>
		client.setContactTrusted(id, on)

	// Joining needs the host window open; open it while the sheet is up.
	// biome-ignore lint/correctness/useExhaustiveDependencies: snapshot only when the sheet opens
	useEffect(() => {
		if (!open) {
			known.current = null
			setAdded(null)
			return
		}
		known.current = new Set(devices.map((d) => d.id))
		// The invite link is the QR code; its short code is for typing in person.
		client.createInviteLink().then(setInvite, () => setInvite(null))
	}, [open])

	// A device that appears while the sheet is open is the one just added.
	useEffect(() => {
		if (!known.current) return
		const fresh = devices.find((d) => !known.current?.has(d.id))
		if (!fresh) return
		known.current.add(fresh.id)
		setAdded(fresh.id)
		if (mine) {
			void client.setContactKind(fresh.id, 'myDevice').catch(() => {})
			void client.setContactTrusted(fresh.id, true).catch(() => {})
		}
	}, [devices, mine, client])

	const addedDevice = devices.find((d) => d.id === added)

	const copy = (text: string) => {
		void copyText(text).then(() =>
			toastManager.add({
				title: t('contacts.add.copied'),
				type: 'success',
			})
		)
	}

	const join = async () => {
		setJoining(true)
		try {
			const entered = joinCode.trim()
			// The invite link above is as good as its code.
			await (entered.includes('pair#')
				? client.pairByLink(entered)
				: client.pairByCode(entered))
			setJoinCode('')
		} catch (error) {
			toastManager.add({
				title: t('settings.devices.pairFailed'),
				description: errorMessage(error),
				type: 'error',
			})
		} finally {
			setJoining(false)
		}
	}

	const qr = (
		<>
			{invite ? (
				<>
					<ShareLink
						url={invite.url}
						onCopy={() => copy(invite.url)}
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
							<Button
								size="sm"
								variant="outline"
								onClick={() => copy(invite.code)}
							>
								<CopyIcon />
								{t('contacts.add.copyCode')}
							</Button>
						</div>
						<p className="text-muted-foreground text-xs">
							{t('contacts.add.codeNote')}
						</p>
					</section>
				</>
			) : (
				<StatusNotice tone="warning" title={t('contacts.add.noCode')} />
			)}
			<form
				className="flex gap-2"
				onSubmit={(e) => {
					e.preventDefault()
					void join()
				}}
			>
				<Input
					className="rounded-full"
					value={joinCode}
					onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
						setJoinCode(e.target.value)
					}
					placeholder={t('contacts.add.pastePlaceholder')}
					aria-label={t('contacts.add.pastePlaceholder')}
				/>
				<Button
					type="submit"
					className="rounded-full"
					disabled={!joinCode.trim() || joining}
				>
					{t('contacts.add.join')}
				</Button>
			</form>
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
								<LinkTab copy={copy} onSent={() => onOpenChange(false)} />
							)}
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
					className="flex flex-1 items-center justify-center gap-1.5 rounded-full py-1.5 text-muted-foreground text-sm aria-pressed:bg-background aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-sm"
				>
					<Icon className="size-4" />
					{label}
				</button>
			))}
		</div>
	)
}

/** One-time 10-minute invite links; both sides confirm before pairing. */
function LinkTab({
	copy,
	onSent,
}: {
	copy: (text: string) => void
	onSent: () => void
}) {
	const { t } = useTranslation()
	const [link, setLink] = useState<string | null>(null)
	const [paste, setPaste] = useState('')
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

	const accept = async () => {
		setBusy(true)
		try {
			await client.pairByLink(paste.trim())
			toastManager.add({
				title: t('contacts.add.linkSent'),
				type: 'success',
			})
			setPaste('')
			onSent()
		} catch (error) {
			toastManager.add({
				title: t('contacts.add.linkFailed'),
				description: errorMessage(error),
				type: 'error',
			})
		} finally {
			setBusy(false)
		}
	}

	return (
		<>
			{link ? (
				<ShareLink
					url={link}
					onCopy={() => copy(link)}
					note={t('contacts.add.linkNote')}
				/>
			) : (
				<Button
					className="rounded-full"
					disabled={busy}
					onClick={() => void create()}
				>
					{t('contacts.add.createLink')}
				</Button>
			)}
			<form
				className="flex gap-2"
				onSubmit={(e) => {
					e.preventDefault()
					void accept()
				}}
			>
				<Input
					className="rounded-full"
					value={paste}
					onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
						setPaste(e.target.value)
					}
					placeholder={t('contacts.add.pasteLink')}
					aria-label={t('contacts.add.pasteLink')}
				/>
				<Button
					type="submit"
					className="rounded-full"
					disabled={!paste.trim() || busy}
				>
					{t('contacts.add.join')}
				</Button>
			</form>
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
