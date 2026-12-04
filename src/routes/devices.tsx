import { useRef, useState } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { DevicesMap } from '@/components/sections/DevicesMap'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient, useContacts, useMyDevice } from '@/core'
import { useBackToClose } from '@/hooks/useBackToClose'
import { useTranslation } from '@/i18n'
import { IS_MOBILE, IS_WEB } from '@/lib/platform'
import { ContactDetailPage } from './contacts'

/**
 * My devices and everyone I send to, as a map. Holder settings join it on
 * desktops in issue #128 stage 3.
 */
export function DevicesPage({
	onSend,
}: {
	onSend?: (contactId: string) => void
} = {}) {
	const { t } = useTranslation()
	const client = useClient()
	const contacts = useContacts().data ?? []
	const me = useMyDevice()
	const [openId, setOpenId] = useState<string | null>(null)
	const closeDetail = useRef({ close: () => setOpenId(null) })
	const open = contacts.find((c) => c.id === openId)
	useBackToClose(!!open, closeDetail)

	if (open)
		return (
			<ContactDetailPage
				device={open}
				nav="devices"
				onBack={() => setOpenId(null)}
				onSend={onSend}
			/>
		)

	const asking = contacts.filter(
		(c) => c.myDeviceRequest === 'received' && !c.blocked
	)
	const answer = (id: string, yes: boolean) =>
		void client
			.setContactKind(id, yes ? 'myDevice' : 'person')
			.catch((error: unknown) =>
				toastManager.add({
					title: t('contacts.failed'),
					description: errorMessage(error),
					type: 'error',
				})
			)

	return (
		<ScreenShell title={t('devices.title')} nav="devices">
			{asking.map((c) => (
				<StatusNotice
					key={c.id}
					tone="info"
					title={t('devices.askTitle', { name: c.name })}
				>
					<div className="flex flex-col gap-2">
						{t('devices.askBody')}
						<div className="flex gap-2">
							<Button size="sm" onClick={() => answer(c.id, true)}>
								{t('devices.confirm')}
							</Button>
							<Button
								size="sm"
								variant="ghost"
								onClick={() => answer(c.id, false)}
							>
								{t('devices.decline')}
							</Button>
						</div>
					</div>
				</StatusNotice>
			))}
			{me && (
				<DevicesMap
					me={{
						id: me.id,
						name: me.name,
						kind: IS_WEB ? 'browser' : IS_MOBILE ? 'phone' : 'computer',
					}}
					contacts={contacts}
					onOpen={setOpenId}
				/>
			)}
			{/* TODO(waft): holder settings on desktops (issue #128, stage 3). */}
		</ScreenShell>
	)
}
