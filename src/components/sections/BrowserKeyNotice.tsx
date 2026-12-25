import { useEffect, useState } from 'react'
import { toastManager } from '@/components/ui/toast'
import { onDeviceKeyNotSaved } from '@/core'
import { t } from '@/i18n'

const TOAST = 'browser-key'

/** Says, until dismissed, that this browser couldn't save the device's key. */
export function BrowserKeyNotice() {
	const [failed, setFailed] = useState(false)
	useEffect(() => onDeviceKeyNotSaved(() => setFailed(true)), [])

	// Not from the listener: it can run while this mounts, before ToastProvider
	// listens for toasts.
	useEffect(() => {
		if (!failed) return
		toastManager.add({
			id: TOAST,
			title: t('browserKeys.title'),
			description: t('browserKeys.body'),
			type: 'warning',
			timeout: 0,
			actionProps: {
				children: t('ok'),
				onClick: () => toastManager.close(TOAST),
			},
		})
	}, [failed])
	return null
}
