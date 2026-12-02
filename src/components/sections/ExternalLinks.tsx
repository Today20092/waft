import { useEffect } from 'react'
import { useNavigate } from 'react-router-dom'
import { toastManager } from '@/components/ui/toast'
import { errorMessage, useClient } from '@/core'
import { useTranslation } from '@/i18n'

/**
 * Opens `waft://` links from outside the app (a scanned QR code): a pairing
 * link pairs at once, since opening it is consent; a share link fills in
 * Receive, where the person picks where it saves.
 */
export function ExternalLinks() {
	const client = useClient()
	const navigate = useNavigate()
	const { t } = useTranslation()

	useEffect(() => {
		const open = async (url: string | null) => {
			if (!url) return
			if (!url.includes('pair#')) {
				navigate('/receive', { state: { link: url } })
				return
			}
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
		const stop = client.onExternalLink((url) => void open(url))
		void client.takeExternalLink().then(open, () => {})
		return stop
	}, [client, navigate, t])

	return null
}
