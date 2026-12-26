import { MapTrifoldIcon, PlusIcon } from '@phosphor-icons/react'
import { useEffect, useRef, useState } from 'react'
import { useLocation } from 'react-router-dom'
import type { NavKey } from '@/components/layouts/AppNav'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { AddContactSheet } from '@/components/sections/AddContactSheet'
import { ConfirmSheet } from '@/components/sections/ConfirmSheet'
import { ContactFace } from '@/components/sections/ContactFace'
import { ContactGrid } from '@/components/sections/ContactGrid'
import { ContactList, type ContactRow } from '@/components/sections/ContactList'
import { DeviceFace } from '@/components/sections/DeviceFace'
import {
	AcceptedDropFolders,
	DropFolderSection,
} from '@/components/sections/DropFolderSection'
import { useExternalLinkTarget } from '@/components/sections/ExternalLinks'
import { HoldSends } from '@/components/sections/HoldSends'
import { type Setting, SettingsList } from '@/components/sections/SettingsList'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { toastManager } from '@/components/ui/toast'
import {
	type Contact,
	errorMessage,
	useClient,
	useContacts,
	useDropFolders,
	useMyDevice,
} from '@/core'
import { useBackToClose } from '@/hooks/useBackToClose'
import { useRouteDetail } from '@/hooks/useRouteDetail'
import { useTranslation } from '@/i18n'
import {
	deviceKind,
	folderLabel,
	isReachable,
	olderVersion,
	timeAgo,
	toFace,
} from '@/lib/format'
import { useMyPhoto } from '@/lib/photo'
import { IS_MOBILE, IS_TAURI } from '@/lib/platform'

type T = ReturnType<typeof useTranslation>['t']

/** "Seen 2 hours ago" when away, or that only Bluetooth reaches it; nothing otherwise, since the face's dot says online or away. */
export function presenceLabel(d: Contact, t: T): string {
	if (d.online) return ''
	if (d.overBluetooth) return t('contacts.overBluetooth')
	if (d.lastSeenMs == null) return ''
	return t('contacts.lastSeen', { when: timeAgo(d.lastSeenMs) })
}

/** Favourites first, then online, then by name. */
function sortContacts(contacts: Contact[]): Contact[] {
	return [...contacts]
		.filter((c) => !c.blocked)
		.sort(
			(a, b) =>
				Number(b.favorite) - Number(a.favorite) ||
				Number(isReachable(b)) - Number(isReachable(a)) ||
				a.name.localeCompare(b.name)
		)
}

/** People and My devices share the profile and map. */
export function ContactsPage({
	onOpenMe,
	onOpenMap,
	onSend,
}: {
	/** Route to the Me page; the routing slice wires it. */
	onOpenMe?: () => void
	/** Route to the Devices map; the routing slice wires it. */
	onOpenMap?: () => void
	/** Start a send to a paired device; the routing slice wires it. */
	onSend?: (endpointId: string) => void
} = {}) {
	const { t } = useTranslation()
	const { data: contacts, error } = useContacts()
	const me = useMyDevice()
	const [openId, setOpenId] = useRouteDetail()
	// Back (Android's swipe) leaves a contact's page for the list, like its back arrow.
	const closeDetail = useRef({ close: () => setOpenId(null) })
	const [adding, setAdding] = useState<null | 'contact' | 'device'>(null)
	const [devicesTab, setDevices] = useState<boolean>()
	const [selected, setSelected] = useState<string>()
	// The menu bar panel's "Add a device or person" opens the sheet at once.
	const { state } = useLocation()
	// biome-ignore lint/correctness/useExhaustiveDependencies: once per link; going back makes a new `state` of the same one
	useEffect(() => {
		if (state?.add) setAdding('contact')
	}, [state?.externalLink])

	const sorted = sortContacts(contacts ?? [])
	const mine = sorted.filter((d) => d.kind === 'myDevice')
	const requests = sorted.filter(
		(d) => d.kind !== 'myDevice' && d.myDeviceRequest === 'received'
	)
	const people = sorted.filter(
		(d) => d.kind !== 'myDevice' && d.myDeviceRequest !== 'received'
	)
	const devices =
		devicesTab ??
		(mine.length > 0 && people.length === 0 && requests.length === 0)
	const person =
		selected === undefined ? people[0] : people.find((d) => d.id === selected)
	// A presence update can reorder the grid. Keep Send aimed at the same person.
	if (person && person.id !== selected) setSelected(person.id)
	const blocked = (contacts ?? []).filter((d) => d.blocked)
	const open = contacts?.find((d) => d.id === openId)
	useExternalLinkTarget(!open && !!contacts)
	useBackToClose(!!open, closeDetail)
	const myName = me?.name ?? ''
	const myPhoto = useMyPhoto()

	// A "this is my device" ask stays on its row after its toast is gone.
	const asks = (d: Contact) => d.myDeviceRequest === 'received' && !d.blocked
	const row = (d: Contact): ContactRow => ({
		contact: toFace(d),
		status: asks(d)
			? t('devices.askTitle', { name: d.name })
			: presenceLabel(d, t),
		tone: asks(d) ? 'warning' : undefined,
		onClick: () => setOpenId(d.id),
	})

	const sheet = (
		<AddContactSheet
			open={adding != null}
			onOpenChange={(o) => !o && setAdding(null)}
			mine={adding === 'device'}
		/>
	)

	if (open)
		return (
			<ContactDetailPage
				device={open}
				onBack={() => setOpenId(null)}
				onSend={onSend}
			/>
		)

	if (error)
		return (
			<ScreenShell title={t('contacts.title')} nav="contacts">
				<p role="alert" className="text-destructive-foreground text-sm">
					{error}
				</p>
			</ScreenShell>
		)

	if (contacts && contacts.length === 0)
		return (
			<ScreenShell
				title={t('contacts.title')}
				nav="contacts"
				action={
					<>
						<Button
							size="lg"
							variant="secondary"
							onClick={() => setAdding('device')}
						>
							{t('contacts.addMyDevice')}
						</Button>
						<Button size="lg" onClick={() => setAdding('contact')}>
							{t('contacts.add.title')}
						</Button>
					</>
				}
			>
				<section className="flex flex-col items-center gap-2 py-10 text-center">
					<ContactFace
						contact={{
							name: myName || '?',
							photo: myPhoto,
							icon: deviceKind(me?.deviceKind),
							presence: 'mine',
							seed: me?.id,
						}}
						size={72}
						showLabel={false}
					/>
					<h2 className="font-semibold text-lg">{t('contacts.emptyTitle')}</h2>
					<p className="max-w-xs text-muted-foreground text-sm">
						{t('contacts.emptyBody')}
					</p>
				</section>
				<HoldSends />
				{sheet}
			</ScreenShell>
		)

	return (
		<ScreenShell
			title={t('contacts.title')}
			nav="contacts"
			headerAction={
				onOpenMap && (
					<Button variant="ghost" size="sm" onClick={onOpenMap}>
						<MapTrifoldIcon />
						{t('contacts.map')}
					</Button>
				)
			}
		>
			<button
				type="button"
				onClick={onOpenMe}
				className="flex items-center gap-3 rounded-3xl bg-muted/60 p-4 text-left hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring"
			>
				<ContactFace
					contact={{
						name: myName || '?',
						photo: myPhoto,
						icon: deviceKind(me?.deviceKind),
						presence: 'mine',
						seed: me?.id,
					}}
					size={52}
					showLabel={false}
				/>
				<span className="min-w-0 flex-1">
					<span className="block truncate font-semibold">{myName}</span>
					<span className="block text-muted-foreground text-xs">
						{t('contacts.myProfile', { count: mine.length + 1 })}
					</span>
				</span>
			</button>
			<fieldset className="grid min-w-0 grid-cols-2 gap-1 rounded-2xl bg-muted/60 p-1.5">
				<legend className="sr-only">{t('contacts.title')}</legend>
				{[false, true].map((showDevices) => (
					<button
						key={String(showDevices)}
						type="button"
						aria-pressed={showDevices === devices}
						onClick={() => setDevices(showDevices)}
						className="min-h-11 rounded-xl font-semibold text-sm hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring aria-pressed:bg-primary/10 aria-pressed:inset-ring-2 aria-pressed:inset-ring-primary"
					>
						{t(showDevices ? 'contacts.myDevices' : 'contacts.title')}
					</button>
				))}
			</fieldset>
			{requests.length > 0 && <ContactList rows={requests.map(row)} />}
			{devices ? (
				<>
					<ContactList
						label={t('contacts.myDevices')}
						action={
							<Button variant="ghost" onClick={() => setAdding('device')}>
								<PlusIcon aria-hidden />
								{t('contacts.addDeviceShort')}
							</Button>
						}
						empty={t('contacts.myDevicesEmpty')}
						rows={mine.map(row)}
					/>
					<HoldSends offer />
				</>
			) : (
				<>
					<div className="flex flex-wrap items-center justify-between">
						<h2 className="font-bold">{t('contacts.people')}</h2>
						<Button variant="ghost" onClick={() => setAdding('contact')}>
							<PlusIcon aria-hidden />
							{t('contacts.addPerson')}
						</Button>
					</div>
					{people.length > 0 && (
						<ContactGrid
							contacts={people}
							selected={selected}
							onSelect={setSelected}
						/>
					)}
					{person && (
						<section
							aria-label={person.name}
							className="grid min-w-0 grid-cols-1 gap-2 rounded-3xl bg-muted/60 px-4 py-3.5"
						>
							<ContactList
								rows={[
									{
										...row(person),
										status:
											presenceLabel(person, t) ||
											t(person.online ? 'contacts.online' : 'contacts.offline'),
									},
								]}
							/>
							{onSend && (
								<Button
									size="lg"
									className="min-h-12 min-w-0"
									onClick={() => onSend(person.id)}
								>
									<span className="truncate">
										{t('contacts.sendTo', { name: person.name })}
									</span>
								</Button>
							)}
						</section>
					)}
				</>
			)}
			{blocked.length > 0 && (
				<ContactList
					label={t('contacts.blocked')}
					rows={blocked.map((d) => ({
						contact: toFace(d),
						status: t('contacts.blockedStatus'),
						tone: 'muted' as const,
						onClick: () => setOpenId(d.id),
					}))}
				/>
			)}
			{sheet}
		</ScreenShell>
	)
}

export function ContactDetailPage({
	device,
	nav = 'contacts',
	onBack,
	onSend,
}: {
	device: Contact
	nav?: NavKey
	onBack: () => void
	onSend?: (contactId: string) => void
}) {
	const { t } = useTranslation()
	const client = useClient()
	const isMine = device.kind === 'myDevice'
	const name_ = device.name
	const older = olderVersion(device)
	const fail = (error: unknown) =>
		toastManager.add({
			title: t('contacts.failed'),
			description: errorMessage(error),
			type: 'error',
		})
	const setMine = (mine: boolean) =>
		void client
			.setContactKind(device.id, mine ? 'myDevice' : 'person')
			.catch(fail)
	const [editing, setEditing] = useState(false)
	const [name, setName] = useState(device.name)
	const [removing, setRemoving] = useState(false)
	const [confirmBlock, setConfirmBlock] = useState(false)
	const [confirmRemove, setConfirmRemove] = useState(false)
	const dropFolders = useDropFolders().data?.filter(
		(f) => f.contact === device.id
	)
	const addDropFolder = async () => {
		const path = await client.pickFolder().catch(fail)
		if (path) await client.addDropFolder(device.id, path).catch(fail)
	}
	const pickSaveDir = async () => {
		const path = await client.pickFolder().catch(fail)
		if (path) await client.setContactSaveDir(device.id, path).catch(fail)
	}

	const setBlocked = async (blocked: boolean) => {
		try {
			await client.setContactBlocked(device.id, blocked)
			toastManager.add({
				title: t(
					blocked ? 'contacts.blockedToast' : 'contacts.unblockedToast',
					{
						name: device.name,
					}
				),
				type: 'success',
			})
		} catch (error) {
			fail(error)
		}
	}

	const saveName = async () => {
		setEditing(false)
		if (!name.trim() || name === device.name) return
		// The name is local to this device; the contact never sees it.
		await client.renameContact(device.id, name.trim()).catch(fail)
	}

	const remove = async () => {
		setRemoving(true)
		try {
			await client.forgetContact(device.id)
			onBack()
		} catch (error) {
			fail(error)
			setRemoving(false)
		}
	}

	return (
		<ScreenShell
			title={name_}
			back={onBack}
			nav={nav}
			action={
				onSend &&
				!device.blocked && (
					<Button size="lg" onClick={() => onSend(device.id)}>
						{t('contacts.sendTo', { name: name_ })}
					</Button>
				)
			}
		>
			<div className="flex flex-col items-center gap-1 py-2">
				<ContactFace contact={toFace(device)} size={88} showLabel={false} />
				<div className="font-semibold text-lg">{name_}</div>
				{/* Empty while online: it keeps its line, so going online moves nothing. */}
				<div className="min-h-4 text-muted-foreground text-xs">
					{device.blocked
						? t('contacts.blockedStatus')
						: presenceLabel(device, t)}
				</div>
				{isMine && !device.blocked && device.faceSynced && (
					<DeviceFace device={device} />
				)}
				{isMine && !device.blocked && !device.faceSynced && !older && (
					<p className="text-balance text-center text-muted-foreground text-xs">
						{t('contacts.faceConnectOnce', { name: name_ })}
					</p>
				)}
			</div>
			{older && (
				<StatusNotice tone="info" title={older}>
					{t('contacts.olderUpdate')}
				</StatusNotice>
			)}
			{device.myDeviceRequest === 'received' && !device.blocked && (
				<StatusNotice
					tone="info"
					title={t('devices.askTitle', { name: name_ })}
				>
					<div className="flex flex-col gap-2">
						{t('devices.askBody')}
						<div className="flex gap-2">
							<Button size="sm" onClick={() => setMine(true)}>
								{t('devices.confirm')}
							</Button>
							<Button size="sm" variant="ghost" onClick={() => setMine(false)}>
								{t('devices.decline')}
							</Button>
						</div>
					</div>
				</StatusNotice>
			)}
			{editing ? (
				<div className="flex flex-col gap-2">
					<form
						className="flex gap-2"
						onSubmit={(e) => {
							e.preventDefault()
							void saveName()
						}}
					>
						<Input
							autoFocus
							className="rounded-full"
							value={name}
							onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
								setName(e.target.value)
							}
							aria-label={t('contacts.nameOnDevice')}
						/>
						<Button type="submit" className="rounded-full">
							{t('contacts.save')}
						</Button>
					</form>
					{device.renamed && (
						<Button
							variant="ghost"
							className="self-center rounded-full"
							onClick={() => {
								setEditing(false)
								void client.clearContactNickname(device.id).catch(fail)
							}}
						>
							{t('contacts.useOwnName')}
						</Button>
					)}
				</div>
			) : null}
			<SettingsList
				rows={[
					{
						kind: 'value',
						label: t('contacts.nameOnDevice'),
						description:
							device.renamed && device.ownName && device.ownName !== device.name
								? t('contacts.ownName', { name: device.ownName })
								: undefined,
						value: device.name,
						onClick: () => {
							setName(device.name)
							setEditing(true)
						},
					},
					{
						kind: 'toggle',
						label: t('contacts.favorite'),
						description: t('contacts.favoriteHint'),
						on: device.favorite,
						onChange: (on) =>
							void client.setContactFavorite(device.id, on).catch(fail),
					},
					// The browser picks its folder per session (Receive screen).
					...(IS_TAURI
						? [
								{
									kind: 'choice',
									label: t('contacts.saveTo', { name: name_ }),
									value: device.saveDir ? 'path' : 'default',
									options: [
										{ value: 'default', label: t('contacts.saveToDefault') },
										...(device.saveDir
											? [{ value: 'path', label: folderLabel(device.saveDir) }]
											: []),
										{ value: 'choose', label: t('settingsScreen.saveToOther') },
									],
									onChange: (value) => {
										if (value === 'default')
											void client.setContactSaveDir(device.id, null).catch(fail)
										if (value === 'choose') void pickSaveDir()
									},
								} satisfies Setting,
							]
						: []),
					{
						kind: 'toggle',
						label: t('contacts.isMyDevice'),
						description:
							device.myDeviceRequest === 'sent'
								? t('contacts.myDeviceWaiting', { name: device.name })
								: device.myDeviceRequest === 'received'
									? t('contacts.myDeviceAsked', { name: device.name })
									: t('contacts.isMyDeviceHint'),
						on: isMine || device.myDeviceRequest === 'sent',
						// A blocked device can't answer, so it can't confirm either.
						disabled: device.blocked,
						onChange: (on) => setMine(on),
					},
				]}
			/>
			{IS_TAURI && !IS_MOBILE && !device.blocked && dropFolders && (
				<DropFolderSection
					name={name_}
					folders={dropFolders}
					onAdd={() => void addDropFolder()}
					onRemove={(id) => void client.removeDropFolder(id).catch(fail)}
					onResume={(id) => void client.resumeDropFolder(id).catch(fail)}
					onPause={(id, paused) =>
						void client.setDropFolderPaused(id, paused).catch(fail)
					}
				/>
			)}
			{device.acceptedDropFolders.length > 0 && (
				<AcceptedDropFolders
					name={name_}
					folders={device.acceptedDropFolders.map((f) => ({
						id: f.id,
						name: f.name,
						savesTo:
							f.saveTo.kind === 'directory'
								? folderLabel(f.saveTo.path)
								: t('receiveScreen.downloads'),
					}))}
					onStop={(id) => void client.stopDropFolder(device.id, id).catch(fail)}
				/>
			)}
			{(device.holds || device.holdsForContacts) && (
				<p className="m-0 text-center text-muted-foreground text-sm">
					{t('devices.holdsSends')}
				</p>
			)}
			<div className="flex flex-wrap justify-center gap-2">
				{device.blocked ? (
					<Button
						variant="secondary"
						className="rounded-full"
						onClick={() => void setBlocked(false)}
					>
						{t('contacts.unblock')}
					</Button>
				) : (
					<Button
						variant="ghost"
						className="rounded-full text-destructive-foreground"
						onClick={() => setConfirmBlock(true)}
					>
						{t('contacts.block')}
					</Button>
				)}
				<Button
					variant="ghost"
					className="rounded-full text-destructive-foreground"
					disabled={removing}
					onClick={() => setConfirmRemove(true)}
				>
					{t('contacts.remove')}
				</Button>
			</div>
			<ConfirmSheet
				open={confirmBlock}
				onOpenChange={setConfirmBlock}
				title={t('contacts.blockTitle', { name: device.name })}
				body={t('contacts.blockBody')}
				action={t('contacts.block')}
				onConfirm={() => void setBlocked(true)}
			/>
			<ConfirmSheet
				open={confirmRemove}
				onOpenChange={setConfirmRemove}
				title={t('contacts.removeTitle', { name: device.name })}
				body={t(isMine ? 'contacts.removeMineBody' : 'contacts.removeBody')}
				action={t('contacts.remove')}
				onConfirm={() => void remove()}
			/>
		</ScreenShell>
	)
}
