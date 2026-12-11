import { useMemo, useRef, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { AddContactSheet } from '@/components/sections/AddContactSheet'
import { ConfirmSheet } from '@/components/sections/ConfirmSheet'
import { ContactFace } from '@/components/sections/ContactFace'
import { ContactList } from '@/components/sections/ContactList'
import { FaceControls } from '@/components/sections/FaceControls'
import { SettingsList } from '@/components/sections/SettingsList'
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
import { useBackToClose } from '@/hooks/useBackToClose'
import { useTranslation } from '@/i18n'
import { recipeFor } from '@/lib/faces'
import { toFace } from '@/lib/format'
import { useMyPhoto } from '@/lib/photo'
import { recipePicture } from '@/lib/waftling/picture'
import { parseRecipe, serialize } from '@/lib/waftling/recipe'
import { ContactDetailPage, presenceLabel } from './contacts'

/** My profile: name, photo, my devices, Add device. */
export function MePage({ onBack }: { onBack?: () => void } = {}) {
	const { t } = useTranslation()
	const client = useClient()
	const me = useMyDevice()
	const contacts = useContacts().data ?? []
	const [adding, setAdding] = useState(false)
	const [editing, setEditing] = useState(false)
	const [name, setName] = useState('')
	const [confirmSame, setConfirmSame] = useState(false)
	const navigate = useNavigate()
	const [openId, setOpenId] = useState<string | null>(null)
	const closeDetail = useRef({ close: () => setOpenId(null) })
	const open = contacts.find((d) => d.id === openId)
	useBackToClose(!!open, closeDetail)
	// The device name is what contacts and nearby devices see.
	const myName = me?.name ?? ''
	const myPhoto = useMyPhoto()
	const settings = useSettings().data
	const myFace = settings?.face ?? null
	const sameFace = settings?.sameFace ?? false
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

	const setSameFace = async (sameFace: boolean) => {
		try {
			// Without a picture this device shows the character its id draws. The
			// others' ids draw another, so share a picture of this one.
			const drawn = recipeFor(me?.id ?? '')
			await client.patchSettings(
				sameFace && !myPhoto
					? {
							sameFace,
							photo: await recipePicture(drawn),
							face: serialize(drawn),
						}
					: { sameFace }
			)
		} catch (error) {
			toastManager.add({
				title: t('contacts.failed'),
				description: errorMessage(error),
				type: 'error',
			})
		}
	}

	if (open)
		return (
			<ContactDetailPage
				device={open}
				onBack={() => setOpenId(null)}
				onSend={(sendTo) => navigate('/', { state: { sendTo } })}
			/>
		)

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
				<FaceControls
					name={myName}
					seed={me?.id ?? myName}
					photo={myPhoto}
					face={myFace}
					wearer={
						mine.length === 0
							? undefined
							: sameFace
								? t('contacts.allDevices')
								: myName
					}
					disabled={!me}
					onSave={(photo, face) => client.patchSettings({ photo, face })}
				/>
				<p className="text-center text-muted-foreground text-xs">
					{t('contacts.onlyContactsSee')}
				</p>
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
						status: presenceLabel(d, t),
						onClick: () => setOpenId(d.id),
					})),
				]}
			/>
			{mine.length > 0 && (
				<SettingsList
					rows={[
						{
							kind: 'toggle',
							label: t('contacts.sameFace'),
							description: t('contacts.sameFaceHint'),
							on: sameFace,
							onChange: (on) =>
								on ? setConfirmSame(true) : void setSameFace(false),
						},
					]}
				/>
			)}
			<ConfirmSheet
				open={confirmSame}
				onOpenChange={setConfirmSame}
				title={t('contacts.sameFaceConfirm')}
				body={t('contacts.sameFaceBody', {
					names: new Intl.ListFormat('en').format(mine.map((d) => d.name)),
				})}
				action={t('contacts.sameFaceAction')}
				onConfirm={() => void setSameFace(true)}
			>
				<div className="flex justify-center pb-4">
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
				</div>
			</ConfirmSheet>
			<AddContactSheet open={adding} onOpenChange={setAdding} mine />
		</ScreenShell>
	)
}
