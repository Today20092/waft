import { FaceControls } from '@/components/sections/FaceControls'
import { type Contact, useClient, useSettings } from '@/core'
import { useTranslation } from '@/i18n'

/** The face controls on another of my devices' page, and whether it wears its new face yet. */
export function DeviceFace({ device }: { device: Contact }) {
	const { t } = useTranslation()
	const client = useClient()
	const shared = useSettings().data?.sameFace ?? false
	const { name } = device
	const status = device.faceWaiting
		? t(device.online ? 'contacts.faceSending' : 'contacts.faceWaiting', {
				name,
			})
		: shared
			? t('contacts.sameFaceOn')
			: ''
	return (
		<div className="flex flex-col items-center gap-1">
			<FaceControls
				name={name}
				seed={device.id}
				photo={device.photo}
				face={device.face}
				wearer={shared ? t('contacts.allDevices') : name}
				onSave={(photo, face) => client.setDeviceFace(device.id, photo, face)}
			/>
			<p
				role="status"
				className="text-balance text-center text-muted-foreground text-xs"
			>
				{status}
			</p>
		</div>
	)
}
