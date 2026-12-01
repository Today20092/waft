import { useState } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { AddContactSheet } from '@/components/sections/AddContactSheet'
import { ContactFace } from '@/components/sections/ContactFace'
import { ContactList, type ContactRow } from '@/components/sections/ContactList'
import { SettingsList } from '@/components/sections/SettingsList'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { toastManager } from '@/components/ui/toast'
import {
	type Contact,
	errorMessage,
	useClient,
	useContacts,
	useMyDevice,
} from '@/core'
import { useTranslation } from '@/i18n'
import { toFace } from '@/lib/format'

type T = ReturnType<typeof useTranslation>['t']

/** "Online" or "Offline". */
// TODO(waft): "Seen 2 hours ago" once Contacts records last-seen times.
export function presenceLabel(d: Contact, t: T): string {
	return t(d.online ? 'contacts.online' : 'contacts.offline')
}

/** My devices first, then online, then by name. */
function sortContacts(contacts: Contact[]): Contact[] {
	return [...contacts]
		.filter((c) => !c.blocked)
		.sort(
			(a, b) =>
				Number(b.online) - Number(a.online) || a.name.localeCompare(b.name)
		)
}

export function ContactsPage({
	onOpenMe,
	onSend,
}: {
	/** Route to the Me page; the routing slice wires it. */
	onOpenMe?: () => void
	/** Start a send to a paired device; the routing slice wires it. */
	onSend?: (endpointId: string) => void
} = {}) {
	const { t } = useTranslation()
	const { data: contacts, error } = useContacts()
	const me = useMyDevice()
	const [openId, setOpenId] = useState<string | null>(null)
	const [adding, setAdding] = useState<null | 'contact' | 'device'>(null)

	const sorted = sortContacts(contacts ?? [])
	const mine = sorted.filter((d) => d.kind === 'myDevice')
	const people = sorted.filter((d) => d.kind !== 'myDevice')
	const open = contacts?.find((d) => d.id === openId)
	const myName = me?.name ?? ''
	// TODO(waft): profile photos.
	const myPhoto = undefined

	const row = (d: Contact, isMine: boolean): ContactRow => ({
		contact: toFace(d),
		status:
			presenceLabel(d, t) +
			(d.trusted ? ` · ${t('contacts.acceptsAutomatically')}` : ''),
		tone: d.online && !isMine ? 'success' : 'muted',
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
						contact={{ name: myName || '?', photo: myPhoto, presence: 'mine' }}
						size={72}
						showLabel={false}
					/>
					<h2 className="font-semibold text-lg">{t('contacts.emptyTitle')}</h2>
					<p className="max-w-xs text-muted-foreground text-sm">
						{t('contacts.emptyBody')}
					</p>
				</section>
				{sheet}
			</ScreenShell>
		)

	return (
		<ScreenShell title={t('contacts.title')} nav="contacts">
			<button
				type="button"
				onClick={onOpenMe}
				className="-mx-2 flex items-center gap-3 rounded-2xl p-2 text-left hover:bg-muted/60"
			>
				<ContactFace
					contact={{ name: myName || '?', photo: myPhoto, presence: 'mine' }}
					size={52}
					showLabel={false}
				/>
				<span className="flex-1">
					<span className="block font-semibold">{myName}</span>
					<span className="block text-muted-foreground text-xs">
						{t('contacts.myProfile', { count: mine.length + 1 })}
					</span>
				</span>
			</button>
			{mine.length > 0 && (
				<ContactList
					label={t('contacts.myDevices')}
					rows={mine.map((d) => row(d, true))}
				/>
			)}
			<ContactList
				label={t('contacts.people')}
				action={
					<Button
						size="xs"
						variant="ghost"
						className="rounded-full"
						onClick={() => setAdding('contact')}
					>
						{t('contacts.addShort')}
					</Button>
				}
				rows={people.map((d) => row(d, false))}
			/>
			{sheet}
		</ScreenShell>
	)
}

export function ContactDetailPage({
	device,
	onBack,
	onSend,
}: {
	device: Contact
	onBack: () => void
	onSend?: (contactId: string) => void
}) {
	const { t } = useTranslation()
	const client = useClient()
	const isMine = device.kind === 'myDevice'
	const name_ = device.name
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
			nav="contacts"
			action={
				onSend && (
					<Button size="lg" onClick={() => onSend(device.id)}>
						{t('contacts.sendTo', { name: name_ })}
					</Button>
				)
			}
		>
			<div className="flex flex-col items-center gap-1 py-2">
				<ContactFace contact={toFace(device)} size={88} showLabel={false} />
				<div className="font-semibold text-lg">{name_}</div>
				<div className="text-muted-foreground text-xs">
					{presenceLabel(device, t)}
				</div>
			</div>
			{editing ? (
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
			) : null}
			<SettingsList
				rows={[
					{
						kind: 'value',
						label: t('contacts.nameOnDevice'),
						value: device.name,
						onClick: () => setEditing(true),
					},
					{
						kind: 'toggle',
						label: t('contacts.acceptWithoutAsking'),
						on: device.trusted,
						onChange: (on) =>
							void client.setContactTrusted(device.id, on).catch(fail),
					},
					{
						kind: 'toggle',
						label: t('contacts.isMyDevice'),
						description: t('contacts.isMyDeviceHint'),
						on: isMine,
						onChange: (on) => setMine(on),
					},
				]}
			/>
			<Button
				variant="ghost"
				className="self-center rounded-full text-destructive-foreground"
				disabled={removing}
				onClick={() => void remove()}
			>
				{t('contacts.remove')}
			</Button>
		</ScreenShell>
	)
}
