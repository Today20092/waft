import { lazy, Suspense, useMemo, useRef, useState } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { AddContactSheet } from '@/components/sections/AddContactSheet'
import { ContactFace } from '@/components/sections/ContactFace'
import { ContactList } from '@/components/sections/ContactList'
import { PhotoCropper } from '@/components/sections/PhotoCropper'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { toastManager } from '@/components/ui/toast'
import { useReactions } from '@/components/waftling/reactions'
import { WaftlingFace } from '@/components/waftling/Waftling'
import {
	errorMessage,
	useClient,
	useContacts,
	useMyDevice,
	useSettings,
} from '@/core'
import { useTranslation } from '@/i18n'
import { toFace } from '@/lib/format'
import { useMyPhoto } from '@/lib/photo'
import { parseRecipe } from '@/lib/waftling/recipe'
import { contactStatus } from './contacts'

// The face library is big; it loads the first time someone opens it.
const FacePicker = lazy(() =>
	import('@/components/sections/FacePicker').then((m) => ({
		default: m.FacePicker,
	}))
)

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
	const [facePickerUsed, setFacePickerUsed] = useState(false)
	const [cropping, setCropping] = useState<File>()
	// The device name is what contacts and nearby devices see.
	const myName = me?.name ?? ''
	const myPhoto = useMyPhoto()
	const myFace = useSettings().data?.face ?? null
	// My Waftling is shown live here; contacts see its picture.
	const myWaftling = useMemo(
		() => (myPhoto ? parseRecipe(myFace) : null),
		[myPhoto, myFace]
	)
	const myMood = useReactions(!!myWaftling?.reactions)
	const mine = contacts.filter((d) => d.kind === 'myDevice' && !d.blocked)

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

	// A data URL from the face picker or the cropper; an empty string removes the photo.
	// `face` is the Waftling behind the picture; any other photo clears it.
	const savePhoto = async (photo: string, face = '') => {
		try {
			await client.patchSettings({ photo, face })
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
				{myWaftling ? (
					<WaftlingFace
						recipe={myWaftling}
						mood={myMood}
						interactive
						label={myName}
						className="size-22 shadow-md"
					/>
				) : (
					<ContactFace
						contact={{
							name: myName || '?',
							photo: myPhoto,
							presence: 'mine',
							seed: me?.id,
						}}
						size={88}
						showLabel={false}
					/>
				)}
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
						setCropping(e.target.files?.[0])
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
						onClick={() => {
							setFacePickerUsed(true)
							setPickingFace(true)
						}}
					>
						{t('contacts.pickFace')}
					</Button>
					{myPhoto && (
						<Button
							size="xs"
							variant="ghost"
							className="rounded-full"
							onClick={() => void savePhoto('')}
						>
							{t('contacts.removePhoto')}
						</Button>
					)}
				</div>
				<p className="text-center text-muted-foreground text-xs">
					{t('contacts.onlyContactsSee')}
				</p>
				{facePickerUsed && (
					<Suspense>
						<FacePicker
							open={pickingFace}
							onOpenChange={setPickingFace}
							name={myName}
							seed={me?.id ?? myName}
							face={myFace}
							onPick={(photo, face) => void savePhoto(photo, face)}
						/>
					</Suspense>
				)}
				<PhotoCropper
					file={cropping}
					onCancel={() => setCropping(undefined)}
					onCrop={(photo) => {
						setCropping(undefined)
						void savePhoto(photo)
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
										seed: me.id,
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
