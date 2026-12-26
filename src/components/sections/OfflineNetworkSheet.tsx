import { useEffect, useState } from 'react'
import QRCode from 'react-qr-code'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPanel,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { Spinner } from '@/components/ui/spinner'
import { errorMessage, type Hotspot, useClient } from '@/core'
import { useTranslation } from '@/i18n'
import { wifiQr } from '@/lib/wifi-qr'
import { CopyButton } from './CopyButton'
import { StatusNotice } from './StatusNotice'

/**
 * Android only: this phone hosts a Wi-Fi network without internet, and the
 * other device joins it by scanning the QR code with its camera. Nearby and
 * transfers then work as on any shared Wi-Fi. Closing the sheet leaves the
 * network up for the send; only "Stop" ends it.
 */
export function OfflineNetworkSheet({
	open,
	onClose,
}: {
	open: boolean
	onClose: () => void
}) {
	const { t } = useTranslation()
	const client = useClient()
	const [hotspot, setHotspot] = useState<Hotspot | null>(null)
	const [busy, setBusy] = useState(true)
	const [error, setError] = useState<string | null>(null)

	// Both Settings and Add a contact can open this sheet. The Android
	// network outlives either screen, including a trip to Send.
	useEffect(() => {
		if (!open) return
		let reading = true
		const stopped = client.onHotspotStopped(() => {
			reading = false
			setHotspot(null)
			setBusy(false)
		})
		setBusy(true)
		setError(null)
		client.currentHotspot().then(
			(network) => {
				if (!reading) return
				setHotspot(network)
				setBusy(false)
			},
			(e) => {
				if (!reading) return
				setError(errorMessage(e))
				setBusy(false)
			}
		)
		return () => {
			reading = false
			stopped()
		}
	}, [client, open])

	const change = async () => {
		setBusy(true)
		setError(null)
		try {
			if (hotspot) {
				await client.stopHotspot()
				setHotspot(null)
			} else {
				setHotspot(await client.startHotspot())
			}
		} catch (e) {
			setError(errorMessage(e))
		} finally {
			setBusy(false)
		}
	}

	return (
		<Drawer
			open={open}
			onOpenChange={(isOpen) => {
				if (!isOpen) onClose()
			}}
		>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('offline.title')}</DrawerTitle>
					<DrawerDescription>{t('offline.description')}</DrawerDescription>
				</DrawerHeader>
				<DrawerPanel className="flex flex-col gap-4">
					{error && (
						<StatusNotice tone="warning" title={t('offline.failed')}>
							<p>{error}</p>
						</StatusNotice>
					)}
					{hotspot ? (
						<section className="flex flex-col items-center gap-4 rounded-3xl bg-muted/60 p-5">
							<div className="rounded-lg bg-white p-3">
								<QRCode
									value={wifiQr(hotspot)}
									size={168}
									aria-label={t('offline.qrLabel', { name: hotspot.ssid })}
								/>
							</div>
							<p className="text-center text-sm">{t('offline.scan')}</p>
							<dl className="flex w-full flex-col gap-2 text-sm">
								<Credential label={t('offline.name')} value={hotspot.ssid} />
								{hotspot.password && (
									<Credential
										label={t('offline.password')}
										value={hotspot.password}
									/>
								)}
							</dl>
							<p className="text-center text-muted-foreground text-xs">
								{t('offline.then')}
							</p>
						</section>
					) : (
						<ol className="flex list-decimal flex-col gap-1 ps-5 text-muted-foreground text-sm">
							<li>{t('offline.step1')}</li>
							<li>{t('offline.step2')}</li>
							<li>{t('offline.step3')}</li>
						</ol>
					)}
				</DrawerPanel>
				<DrawerFooter className="*:rounded-full">
					<Button
						size="lg"
						variant={hotspot ? 'secondary' : 'default'}
						onClick={change}
						disabled={busy}
					>
						{busy && <Spinner />}
						{t(hotspot ? 'offline.stop' : 'offline.start')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}

function Credential({ label, value }: { label: string; value: string }) {
	return (
		<div className="flex items-center gap-2 rounded-full bg-background py-1 pr-1 pl-4">
			<dt className="sr-only">{label}</dt>
			<dd className="min-w-0 flex-1 truncate font-mono text-xs">
				<span aria-hidden className="text-muted-foreground">
					{label}:{' '}
				</span>
				{value}
			</dd>
			<CopyButton text={value} />
		</div>
	)
}
