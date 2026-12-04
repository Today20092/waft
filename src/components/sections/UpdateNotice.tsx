import { useEffect } from 'react'
import { toastManager } from '@/components/ui/toast'
import { type UpdateInfo, useClient, useUpdate, type WaftClient } from '@/core'
import { useTranslation } from '@/i18n'

/**
 * Installs a desktop update in place and restarts, or opens the download page
 * for one installed by hand (Android outside Play).
 */
export async function applyUpdate(client: WaftClient, update: UpdateInfo) {
	if (update.downloadUrl) {
		const { openUrl } = await import('@tauri-apps/plugin-opener')
		return openUrl(update.downloadUrl)
	}
	return client.installUpdate()
}

/** The action that applies an update: restart in place, or download it. */
export const updateActionKey = (update: UpdateInfo) =>
	update.downloadUrl
		? ('settingsScreen.updateDownload' as const)
		: ('settingsScreen.updateRestart' as const)

/** Says at launch that a newer version is ready, so nobody has to open Settings to find out. */
export function UpdateNotice() {
	const client = useClient()
	const update = useUpdate()
	const { t } = useTranslation()

	useEffect(() => {
		if (!update?.available) return
		toastManager.add({
			title: t('settingsScreen.updateAvailable', { version: update.version }),
			timeout: 10_000,
			actionProps: {
				children: t(updateActionKey(update)),
				onClick: () =>
					void applyUpdate(client, update).catch(() => {
						toastManager.add({
							title: t('settingsScreen.updateFailed'),
							type: 'error',
						})
					}),
			},
		})
	}, [client, update, t])

	return null
}
