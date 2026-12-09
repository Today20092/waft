import { useEffect, useRef, useState } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { DevicesMap } from '@/components/sections/DevicesMap'
import { HoldingSettings, toGb } from '@/components/sections/HoldingSettings'
import { StatusNotice } from '@/components/sections/StatusNotice'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import {
	errorMessage,
	type Holding,
	useClient,
	useContacts,
	useCoreEvents,
	useMyDevice,
	useOutbox,
	useSettings,
} from '@/core'
import { useBackToClose } from '@/hooks/useBackToClose'
import { useTranslation } from '@/i18n'
import { formatFileSize } from '@/lib/format'
import { ContactDetailPage } from './contacts'

/**
 * My devices and everyone I send to, as a map; below it, on desktops, the
 * holder settings (issue 128).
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
	const settings = useSettings().data
	// A standby copy beside a direct offer is no held send on the map (ADR 0013).
	const outbox = (useOutbox().data ?? []).filter((e) => !e.alongside)
	const [holding, setHolding] = useState<Holding>()
	const [heldChanged, setHeldChanged] = useState(0)
	useCoreEvents((event) => {
		if (event.kind === 'held') setHeldChanged((n) => n + 1)
	})
	// biome-ignore lint/correctness/useExhaustiveDependencies: a changed setting or held store changes what is held and its badge.
	useEffect(() => {
		client.holding().then(setHolding, () => {})
	}, [client, settings, heldChanged])
	const [openId, setOpenId] = useState<string | null>(null)
	const closeDetail = useRef({ close: () => setOpenId(null) })
	const open = contacts.find((c) => c.id === openId)
	useBackToClose(!!open, closeDetail)

	if (open)
		return (
			<ContactDetailPage
				device={open}
				nav="contacts"
				onBack={() => setOpenId(null)}
				onSend={onSend}
			/>
		)

	const asking = contacts.filter(
		(c) => c.myDeviceRequest === 'received' && !c.blocked
	)
	// A missing folder pauses holding: the map shouldn't say this device keeps sends.
	const holds =
		!!holding?.available &&
		!holding?.folderMissing &&
		!!settings &&
		(settings.holdForMyDevices || settings.holdForContacts)
	// Where a held send waits: what this desktop holds, and what I sent that a holder keeps.
	const waiting = new Set([
		...(holding?.items.map((h) => h.forDevice) ?? []),
		...outbox.filter((e) => e.state.kind === 'held').map((e) => e.contact),
	])
	// Holders keeping a copy of something I sent: two when it is kept twice.
	const keeping = new Set(
		outbox.flatMap((e) =>
			e.state.kind === 'held'
				? [e.state.holder, ...e.state.copies.map((c) => c.holder)]
				: []
		)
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
		<ScreenShell title={t('devices.title')} back nav="contacts">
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
						kind: me.deviceKind,
					}}
					contacts={contacts}
					sends={outbox}
					onOpen={setOpenId}
					onSend={onSend}
					onCancel={(id) =>
						void client.cancelOutbox(id).catch((error: unknown) =>
							toastManager.add({
								title: t('contacts.failed'),
								description: errorMessage(error),
								type: 'error',
							})
						)
					}
					waiting={waiting}
					keeping={keeping}
					meHolds={
						holds && holding && settings
							? t('devices.holdsUsage', {
									used: formatFileSize(holding.usedBytes),
									limit: toGb(settings.holdLimitBytes),
								})
							: undefined
					}
				/>
			)}
			{settings && holding?.available && (
				<section id="holding" className="flex flex-col gap-2">
					<h2 className="font-medium text-muted-foreground text-xs uppercase tracking-wide">
						{t('holding.title')}
					</h2>
					<HoldingSettings settings={settings} />
				</section>
			)}
		</ScreenShell>
	)
}
