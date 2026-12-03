import { useRef, useState } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { AddContactSheet } from '@/components/sections/AddContactSheet'
import { ContactFace } from '@/components/sections/ContactFace'
import { ContactList } from '@/components/sections/ContactList'
import { FacePicker } from '@/components/sections/FacePicker'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient, useContacts, useMyDevice } from '@/core'
import { useTranslation } from '@/i18n'
import { toFace } from '@/lib/format'
import { squarePhoto, useMyPhoto } from '@/lib/photo'
import { contactStatus } from './contacts'

/** My profile: name, photo, my devices, Add device. */
export function MePage({ onBack }: { onBack?: () => void } = {}) {
	const { t } = useTranslation()
	const client = useClient()
	const me = useMyDevice()
	const contacts = useContacts().data ?? []
	const [adding, setAdding] = useState(false)
	const [editing, setEditing] = useState(false)
	const [name, setName] = useState('')
	const photoInput = useRef<HTMLInputElement>(null)
	const [pickingFace, setPickingFace] = useState(false)
	// The device name is what contacts and nearby devices see.
	const myName = me?.name ?? ''
	const myPhoto = useMyPhoto()
	const mine = contacts.filter((d) => d.kind === 'myDevice')

	const saveName = async (deviceName: string) => {
		try {
			await client.patchSettings({ deviceName })
		} catch (error) {
			toastManager.add({
				title: t('contacts.failed'),
				description: errorMessage(error),
				type: 'error',
			})
		}
	}

	const save = async () => {
		setEditing(false)
		if (!name.trim() || name === myName) return
		await saveName(name.trim())
	}

	const pickPhoto = async (file: File | string | undefined) => {
		try {
			// An empty string removes the photo; a string is a picked face, ready to save.
			const photo =
				typeof file === 'string' ? file : file ? await squarePhoto(file) : ''
			await client.patchSettings({ photo })
		} catch {
			toastManager.add({ title: t('contacts.photoFailed'), type: 'error' })
		}
	}

	return (
		<ScreenShell
			title={t('contacts.me')}
			back={onBack ?? true}
			nav="contacts"
			action={
				<Button size="lg" onClick={() => setAdding(true)}>
					{t('contacts.addDevice')}
				</Button>
			}
		>
			<div className="flex flex-col items-center gap-2 py-2">
				<ContactFace
					contact={{ name: myName || '?', photo: myPhoto, presence: 'mine' }}
					size={88}
					showLabel={false}
				/>
				{editing ? (
					<form
						className="flex w-full gap-2"
						onSubmit={(e) => {
							e.preventDefault()
							void save()
						}}
					>
						<Input
							autoFocus
							className="rounded-full text-center"
							value={name}
							onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
								setName(e.target.value)
							}
							aria-label={t('contacts.yourName')}
						/>
						<Button type="submit" className="rounded-full">
							{t('contacts.save')}
						</Button>
					</form>
				) : (
					<>
						<div className="font-semibold text-lg">{myName}</div>
						<Button
							size="xs"
							variant="ghost"
							className="rounded-full"
							disabled={!me}
							onClick={() => {
								setName(myName)
								setEditing(true)
							}}
						>
							{t('contacts.editName')}
						</Button>
					</>
				)}
				<input
					ref={photoInput}
					type="file"
					accept="image/*"
					hidden
					onChange={(e) => {
						void pickPhoto(e.target.files?.[0])
						e.target.value = ''
					}}
				/>
				<div className="flex gap-1">
					<Button
						size="xs"
						variant="ghost"
						className="rounded-full"
						disabled={!me}
						onClick={() => photoInput.current?.click()}
					>
						{t(myPhoto ? 'contacts.changePhoto' : 'contacts.addPhoto')}
					</Button>
					<Button
						size="xs"
						variant="ghost"
						className="rounded-full"
						disabled={!me}
						onClick={() => setPickingFace(true)}
					>
						{t('contacts.pickFace')}
					</Button>
					{myPhoto && (
						<Button
							size="xs"
							variant="ghost"
							className="rounded-full"
							onClick={() => void pickPhoto(undefined)}
						>
							{t('contacts.removePhoto')}
						</Button>
					)}
				</div>
				<p className="text-center text-muted-foreground text-xs">
					{t('contacts.onlyContactsSee')}
				</p>
				<FacePicker
					open={pickingFace}
					onOpenChange={setPickingFace}
					onPick={(photo) => {
						setPickingFace(false)
						void pickPhoto(photo)
					}}
				/>
			</div>
			<ContactList
				label={t('contacts.myDevices')}
				rows={[
					...(me
						? [
								{
									contact: {
										name: myName,
										photo: myPhoto,

										presence: 'mine' as const,
									},
									status: t('contacts.thisDevice'),
									tone: 'success' as const,
									trailing: <span />,
								},
							]
						: []),
					...mine.map((d) => ({
						contact: toFace(d),
						status: contactStatus(d, t),
					})),
				]}
			/>
			<AddContactSheet open={adding} onOpenChange={setAdding} mine />
		</ScreenShell>
	)
}
