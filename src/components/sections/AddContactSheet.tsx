import { ShareNetworkIcon } from '@phosphor-icons/react'
import { useCallback, useEffect, useRef, useState } from 'react'
import QRCode from 'react-qr-code'
import { Swap } from '@/components/motion/swap'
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
	useSettings,
} from '@/core'
import { useShare } from '@/hooks/useShare'
import { useTranslation } from '@/i18n'
import { deviceLabel, nearbyAppName, toFace } from '@/lib/format'
import { inviteKind } from '@/lib/invite'
import { IS_ANDROID, IS_NEARBY_CAPABLE } from '@/lib/platform'
import { cn } from '@/lib/utils'
import { LandedFace } from './ContactFace'
import { ContactList } from './ContactList'
import { CopyButton } from './CopyButton'
import { InviteField } from './InviteField'
import { OfflineNetworkSheet } from './OfflineNetworkSheet'
import { VerificationSheet } from './PairRequestSheet'
import { StatusNotice } from './StatusNotice'
import { Waiting } from './Waiting'

/**
 * Add a contact or, with `mine`, one of my own devices. One screen, top to
 * bottom: take their code (scan or type), show mine, pick someone nearby.
 */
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
		// One invite is the QR code, the link and the code to say.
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

	// A link carries its own address, a code is looked up.
	const pairWith = async (entered: string) => {
		const contact = await (inviteKind(entered) === 'link'
			? client.pairByLink(entered)
			: client.pairByCode(entered))
		pairedWith(contact.id)
	}

	return (
		<Drawer open={open} onOpenChange={onOpenChange}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>
						<Swap on={!!addedDevice}>
							{addedDevice
								? t(mine ? 'contacts.add.deviceAdded' : 'contacts.add.added', {
										name: addedDevice.name,
									})
								: t(mine ? 'contacts.addDevice' : 'contacts.add.title')}
						</Swap>
					</DrawerTitle>
				</DrawerHeader>
				<DrawerPanel className="flex flex-col gap-4">
					{addedDevice ? (
						<div className="flex justify-center py-2">
							<LandedFace contact={toFace(addedDevice)} size={80} />
						</div>
					) : (
						<>
							<InviteField
								onPair={pairWith}
								exclude={invite ? [invite.code, invite.url] : []}
							/>
							<p className="flex items-center gap-3 text-muted-foreground text-xs before:h-px before:flex-1 before:bg-border after:h-px after:flex-1 after:bg-border">
								{t(mine ? 'contacts.add.orShowDevice' : 'contacts.add.orShow')}
							</p>
							{invite ? (
								<MyCode invite={invite} mine={mine} />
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
										IS_NEARBY_CAPABLE ? 'min-h-92' : 'min-h-70'
									)}
								>
									<Waiting title={t('contacts.add.makingCode')} />
								</div>
							)}
							{!mine && IS_NEARBY_CAPABLE && (
								<Nearby onSent={() => onOpenChange(false)} />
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

/** This device's invite: a QR code to scan, a code to say, a link to send. */
function MyCode({ invite, mine }: { invite: InviteLink; mine: boolean }) {
	const { t } = useTranslation()
	const share = useShare()
	// 417-apple-river-stone, always on two lines: the box keeps its height
	// whatever the words are.
	const [number, first, ...rest] = invite.code.split('-')
	return (
		<section className="flex flex-col items-center gap-3">
			<div className="rounded-2xl border bg-white p-2">
				<QRCode value={invite.url} size={148} />
			</div>
			<p className="text-center text-muted-foreground text-xs">
				{t(mine ? 'contacts.add.deviceNote' : 'contacts.add.qrNote')}
			</p>
			{/* No code where it can't be found: a browser has no local network. */}
			{invite.code && (
				<div className="w-full rounded-3xl bg-muted/60 px-4 py-3 text-center">
					<p className="text-muted-foreground text-xs">
						{t(
							mine ? 'contacts.add.codeTitleDevice' : 'contacts.add.codeTitle'
						)}
					</p>
					<p className="whitespace-nowrap font-semibold text-xl" translate="no">
						<span className="block">
							{number} {first}
						</span>
						<span className="block">{rest.join(' ')}</span>
					</p>
				</div>
			)}
			<div className={cn('grid w-full gap-2', invite.code && 'grid-cols-2')}>
				{invite.code && (
					<CopyButton
						size="lg"
						className="rounded-full"
						text={invite.code}
						label={t('contacts.add.copyCode')}
					/>
				)}
				{share ? (
					<Button
						size="lg"
						variant="outline"
						className="rounded-full"
						// A closed share sheet rejects; nothing to tell anyone.
						onClick={() => void share(invite.url).catch(() => {})}
					>
						<ShareNetworkIcon aria-hidden />
						{t('contacts.add.sendLink')}
					</Button>
				) : (
					<CopyButton
						size="lg"
						className="rounded-full"
						text={invite.url}
						label={t('contacts.add.copyLink')}
					/>
				)}
			</div>
			<p className="text-center text-muted-foreground text-xs">
				{t(invite.code ? 'contacts.add.codeNote' : 'contacts.add.linkNote')}
			</p>
		</section>
	)
}

/** How long to look before saying no one was found. */
const FIRST_SCAN_MS = 10_000

/** Bluetooth can find phones for a send. Pairing needs a shared network. */
function Nearby({ onSent }: { onSent: () => void }) {
	const { t } = useTranslation()
	const client = useClient()
	const unavailableReason = useNearbyUnavailable()?.reason ?? null
	const bluetooth = useSettings().data?.bluetoothNearby
	// Bluetooth needs no network, so it goes on where the network can't.
	const devices = (useNearby().data ?? []).filter(
		(d) => !unavailableReason || d.overBluetooth
	)
	const unavailable = bluetooth || devices.length ? null : unavailableReason
	const [pending, setPending] = useState<{ id: string; name: string } | null>(
		null
	)
	const [hidden, setHidden] = useState(false)
	const [waiting, clearWaiting] = usePairWaiting()
	const [scanned, setScanned] = useState(false)
	const [offline, setOffline] = useState(false)
	// Set once you've confirmed the code; it stays up while they decide.
	const code =
		pending && waiting?.deviceId === pending.id ? waiting.code : undefined

	// Hold "looking" through the first scan so "no one found" doesn't flash.
	useEffect(() => {
		const id = setTimeout(() => setScanned(true), FIRST_SCAN_MS)
		return () => clearTimeout(id)
	}, [])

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
		<section className="flex flex-col gap-2">
			<h3 className="font-medium text-sm">{t('contacts.add.nearby')}</h3>
			{unavailable || devices.length === 0 ? (
				<>
					<p className="text-muted-foreground text-sm" role="status">
						{unavailable ? (
							// The engine's own reason, kept for support.
							<span title={unavailable}>{t('contacts.add.nearbyBlocked')}</span>
						) : scanned ? (
							t(
								bluetooth
									? 'contacts.add.bluetoothEmpty'
									: 'contacts.add.nearbyEmpty'
							)
						) : (
							t('contacts.add.nearbyScanning')
						)}
					</p>
					{/* No shared Wi-Fi at all: an Android phone can make one. */}
					{IS_ANDROID && (unavailable || scanned) && (
						<>
							<Button
								variant="ghost"
								className="rounded-full"
								onClick={() => setOffline(true)}
							>
								{t('offline.open')}
							</Button>
							<OfflineNetworkSheet
								open={offline}
								onClose={() => setOffline(false)}
							/>
						</>
					)}
				</>
			) : (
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
								status: t(
									d.overBluetooth
										? 'contacts.add.overBluetooth'
										: 'contacts.add.onThisNetwork'
								),
								trailing: !d.overBluetooth && (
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
					{devices.some((d) => d.overBluetooth) && (
						<p className="text-muted-foreground text-xs">
							{t('contacts.add.bluetoothNote')}
						</p>
					)}
					{devices.some((d) => !d.overBluetooth && !nearbyAppName(d)) && (
						<p className="text-muted-foreground text-xs">
							{t('contacts.add.nearbyNote')}
						</p>
					)}
				</>
			)}
		</section>
	)
}
