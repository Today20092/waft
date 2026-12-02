import { useEffect, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { Button } from '@/components/ui/button'
import {
	Drawer,
	DrawerDescription,
	DrawerFooter,
	DrawerHeader,
	DrawerPopup,
	DrawerTitle,
} from '@/components/ui/drawer'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient } from '@/core'
import { useTranslation } from '@/i18n'

/**
 * Opens `waft://` links from outside the app (a scanned QR code, a tapped
 * link). A share link fills in Receive, where the person picks where it
 * saves. A pairing link asks first: any web page can link one, and pairing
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
			if (url.includes('pair#')) setInvite(url)
			else navigate('/receive', { state: { link: url } })
		}
		const stop = client.onExternalLink(open)
		void client.takeExternalLink().then(open, () => {})
		return stop
	}, [client, navigate])

	const pair = async (url: string) => {
		setInvite(null)
		navigate('/contacts')
		try {
			const contact = await client.pairByLink(url)
			toastManager.add({
				title: t('contacts.add.added', { name: contact.name }),
				type: 'success',
			})
		} catch (error) {
			toastManager.add({
				title: t('settings.devices.pairFailed'),
				description: errorMessage(error),
				type: 'error',
			})
		}
	}

	return (
		<Drawer open={!!invite} onOpenChange={(o) => !o && setInvite(null)}>
			<DrawerPopup showBar>
				<DrawerHeader>
					<DrawerTitle>{t('externalLink.pairTitle')}</DrawerTitle>
					<DrawerDescription>{t('externalLink.pairBody')}</DrawerDescription>
				</DrawerHeader>
				<DrawerFooter className="*:rounded-full">
					<Button size="lg" onClick={() => invite && void pair(invite)}>
						{t('externalLink.pair')}
					</Button>
					<Button size="lg" variant="ghost" onClick={() => setInvite(null)}>
						{t('sendScreen.cancel')}
					</Button>
				</DrawerFooter>
			</DrawerPopup>
		</Drawer>
	)
}
