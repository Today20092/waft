import { lazy, Suspense, useRef, useState } from 'react'
import { PhotoCropper } from '@/components/sections/PhotoCropper'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import { errorMessage } from '@/core'
import { useTranslation } from '@/i18n'

// The face library is big; it loads the first time someone opens it.
const FacePicker = lazy(() =>
	import('@/components/sections/FacePicker').then((m) => ({
		default: m.FacePicker,
	}))
)

/** Changes the face of one of my devices: a photo, a face from the picker, or none. */
export function FaceControls({
	name,
	seed,
	photo,
	face,
	wearer,
	disabled,
	onSave,
}: {
	/** The device's name, for the initials option. */
	name: string
	/** Its id, which picks the background and character the picker opens on. */
	seed: string
	photo?: string | null
	/** The Waftling recipe behind `photo`, if it is one. */
	face?: string | null
	/** Who gets the face ("Phone", "all your devices"), when there is a choice. */
	wearer?: string
	disabled?: boolean
	/** A picture and the recipe behind it ('' for none); an empty photo removes it. */
	onSave: (photo: string, face: string) => Promise<unknown>
}) {
	const { t } = useTranslation()
	const photoInput = useRef<HTMLInputElement>(null)
	const [picking, setPicking] = useState(false)
	const [pickerUsed, setPickerUsed] = useState(false)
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
					onClick={() => {
						setPickerUsed(true)
						setPicking(true)
					}}
				>
					{t('contacts.pickFace')}
				</Button>
				{photo && (
					<Button
						size="xs"
						variant="ghost"
						className="rounded-full"
						disabled={disabled}
						onClick={() => save('')}
					>
						{t('contacts.removePhoto')}
					</Button>
				)}
			</div>
			{pickerUsed && (
				<Suspense>
					<FacePicker
						open={picking}
						onOpenChange={setPicking}
						name={name}
						seed={seed}
						face={face}
						wearer={wearer}
						onPick={save}
					/>
				</Suspense>
			)}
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
