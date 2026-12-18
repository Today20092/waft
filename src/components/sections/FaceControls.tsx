import { lazy, Suspense, useRef, useState } from 'react'
import { PhotoCropper } from '@/components/sections/PhotoCropper'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import { errorMessage } from '@/core'
import { useTranslation } from '@/i18n'

const FacePicker = lazy(() => import('./FacePicker'))

/** Changes the face of one of my devices: a photo, a face from the picker, or the device icon. */
export function FaceControls({
	photo,
	wearer,
	disabled,
	onSave,
}: {
	photo?: string | null
	/** Who gets the face ("Phone", "all your devices"), when there is a choice. */
	wearer?: string
	disabled?: boolean
	/** New pictures clear any legacy recipe. The device icon is an empty picture with face 'device'. */
	onSave: (photo: string, face: string) => Promise<unknown>
}) {
	const { t } = useTranslation()
	const photoInput = useRef<HTMLInputElement>(null)
	const [picking, setPicking] = useState(false)
	const [cropping, setCropping] = useState<File>()

	const save = (photo: string, face = '') =>
		void onSave(photo, face).catch((error) =>
			toastManager.add({
				title: t('contacts.faceFailed'),
				description: errorMessage(error),
				type: 'error',
			})
		)

	return (
		<>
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
			<div className="flex flex-wrap justify-center gap-1">
				<Button
					size="xs"
					variant="ghost"
					className="rounded-full"
					disabled={disabled}
					onClick={() => photoInput.current?.click()}
				>
					{t(photo ? 'contacts.changePhoto' : 'contacts.addPhoto')}
				</Button>
				<Button
					size="xs"
					variant="ghost"
					className="rounded-full"
					disabled={disabled}
					onClick={() => setPicking(true)}
				>
					{t('contacts.pickFace')}
				</Button>
				<Button
					size="xs"
					variant="ghost"
					className="rounded-full aria-pressed:bg-accent"
					aria-pressed={!photo}
					disabled={disabled}
					onClick={() => save('', 'device')}
				>
					{t('contacts.useDeviceIcon')}
				</Button>
			</div>
			<Suspense fallback={null}>
				<FacePicker
					open={picking}
					onOpenChange={setPicking}
					photo={photo}
					wearer={wearer}
					onPick={(photo) => onSave(photo, '')}
				/>
			</Suspense>
			<PhotoCropper
				file={cropping}
				onCancel={() => setCropping(undefined)}
				onCrop={(photo) => {
					setCropping(undefined)
					save(photo)
				}}
			/>
		</>
	)
}
