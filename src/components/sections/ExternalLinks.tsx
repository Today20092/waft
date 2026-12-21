import { useEffect, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { TextShimmer } from '@/components/motion/text-shimmer'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { Spinner } from '@/components/ui/spinner'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient } from '@/core'
import { useTranslation } from '@/i18n'
import { appLink } from '@/lib/get-app'
import { IS_WEB } from '@/lib/platform'
import { StatusNotice } from './StatusNotice'

/**
 * Opens `waft://` links from outside the app (a scanned QR code, a tapped
 * link). A share link fills in Receive, where the person picks where it
 * saves. A request link opens Send, aimed at its maker. A pairing link asks first: any web page can link one, and pairing
 * lets that device see when this one is online and send it files.
 */
export function ExternalLinks() {
	const client = useClient()
	const navigate = useNavigate()
	const { t } = useTranslation()
	const [invite, setInvite] = useState<string | null>(null)

	useEffect(() => {
		const open = (url: string | null) => {
			if (!url) return
			if (url.startsWith('waft://prompt#'))
				navigate('/history', { state: { prompt: url.split('#')[1] } })
			else if (url.includes('pair#')) setInvite(url)
			else if (url === 'waft://people') navigate('/contacts')
			// The desktop tray's "Holding…" line.
			else if (url === 'waft://history') navigate('/history')
			// A finished transfer's notification: its row opens.
			else if (url.startsWith('waft://history#'))
				navigate('/history', { state: { row: url.split('#')[1] } })
			// A request link: send files to whoever made it.
			// The browser stays on /request (its own route), so a reload isn't the site's home page.
			else if (url.includes('request#'))
				navigate(IS_WEB ? '/request' : '/', { state: { request: url } })
			else navigate('/receive', { state: { link: url } })
		}
		const stop = client.onExternalLink(open)
		void client.takeExternalLink().then(open, () => {})
		return stop
	}, [client, navigate])

	const [busy, setBusy] = useState(false)
	const [failed, setFailed] = useState<string | null>(null)
	const close = () => {
		setInvite(null)
		setFailed(null)
	}

	// Stays open while pairing, so there's a visible "connecting" and any
	// failure shows here, where the person just tapped.
	const pair = async (url: string) => {
		setBusy(true)
		setFailed(null)
		try {
			const contact = await client.pairByLink(url)
			close()
			navigate('/contacts')
			toastManager.add({
				title: t('contacts.add.added', { name: contact.name }),
				type: 'success',
			})
		} catch (error) {
			setFailed(errorMessage(error))
		} finally {
			setBusy(false)
		}
	}

	return (
		<Drawer open={!!invite} onOpenChange={(o) => !o && !busy && close()}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('externalLink.pairTitle')}</DrawerTitle>
					<DrawerDescription>{t('externalLink.pairBody')}</DrawerDescription>
				</DrawerHeader>
				{(busy || failed) && (
					<div className="px-6 text-sm" aria-live="polite">
						{busy ? (
							<TextShimmer className="text-sm">
								{t('contacts.add.finding')}
							</TextShimmer>
						) : (
							<StatusNotice
								tone="error"
								title={t('settings.devices.pairFailed')}
							>
								<p>{failed}</p>
								<p>{t('externalLink.askAgain')}</p>
							</StatusNotice>
						)}
					</div>
				)}
				<DrawerFooter className="*:rounded-full">
					<Button
						size="lg"
						disabled={busy}
						onClick={() => invite && void pair(invite)}
					>
						{busy ? (
							<>
								<Spinner />
								{t('contacts.add.connecting')}
							</>
						) : (
							t(failed ? 'externalLink.tryAgain' : 'externalLink.pair')
						)}
					</Button>
					{/* In a browser, the installed app may be the one meant to pair. */}
					{IS_WEB && invite && (
						<Button
							size="lg"
							variant="outline"
							disabled={busy}
							render={<a href={appLink(invite) ?? invite} />}
						>
							{t('externalLink.openInApp')}
						</Button>
					)}
					<Button size="lg" variant="ghost" disabled={busy} onClick={close}>
						{t('sendScreen.cancel')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
