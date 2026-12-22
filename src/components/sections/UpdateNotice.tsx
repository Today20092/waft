import { useEffect, useState } from 'react'
import { toastManager } from '@/components/ui/toast'
import {
	errorMessage,
	type UpdateInfo,
	useClient,
	useSettings,
	useUpdate,
	type WaftClient,
} from '@/core'
import { useTranslation } from '@/i18n'
import { IS_ANDROID, openInBrowser } from '@/lib/platform'
import { useWhatsNew } from './WhatsNewSheet'

/**
 * Installs an update in place (desktop restarts; Android downloads the APK and
 * hands it to its installer), or opens the download page when the feed names
 * no APK or the in-place update failed.
 */
export async function applyUpdate(client: WaftClient, update: UpdateInfo) {
	if (update.downloadUrl) return openInBrowser(update.downloadUrl)
	return client.installUpdate()
}

/** The action that applies an update: restart, update in place, or download it. */
export const updateActionKey = (update: UpdateInfo, android = IS_ANDROID) =>
	update.downloadUrl
		? ('settingsScreen.updateDownload' as const)
		: android
			? ('settingsScreen.updateInstall' as const)
			: ('settingsScreen.updateRestart' as const)

/**
 * Whether the update installs by itself when Waft is idle: a desktop install
 * that can update unattended, with the setting on. Not once it has waited two
 * days (the window never left the screen): then someone has to act on it.
 */
export const installsByItself = (update: UpdateInfo, automatic: boolean) =>
	!IS_ANDROID &&
	!update.downloadUrl &&
	!update.manualOnly &&
	automatic &&
	!update.overdue

/**
 * Says a newer version is ready when someone has to act on it, so nobody has
 * to open Settings to find out; and, once, that Waft updated itself. An
 * update that installs by itself, or failed, stays in Settings.
 */
export function UpdateNotice() {
	const client = useClient()
	const [update] = useUpdate()
	const openWhatsNew = useWhatsNew()
	const { data: settings } = useSettings()
	const { t } = useTranslation()
	const [told] = useState(() => new Set<string>())

	useEffect(() => {
		if (!update?.available || !settings) return
		if (update.state?.kind === 'failed') return
		if (installsByItself(update, settings.installUpdatesAutomatically)) return
		if (told.has(update.version)) return
		told.add(update.version)
		toastManager.add({
			title: t('settingsScreen.updateAvailable', { version: update.version }),
			timeout: 10_000,
			actionProps: {
				children: t(updateActionKey(update)),
				onClick: () =>
					void applyUpdate(client, update).catch((e) => {
						toastManager.add({
							title: t('settingsScreen.updateFailed'),
							description: errorMessage(e),
							type: 'error',
						})
					}),
			},
		})
	}, [client, update, settings, t, told])

	useEffect(() => {
		if (!update?.justUpdated) return
		const version = update.version
		// A relaunch from the tray runs hidden: wait for the window to open.
		// The shell says "just updated" for the whole run, and Android rebuilds
		// this screen on each reopen: remember the toast past one mount.
		const key = `waft.updatedToast.${version}`
		const show = () => {
			if (document.visibilityState !== 'visible' || told.has('updated')) return
			told.add('updated')
			try {
				if (localStorage.getItem(key) === '1') return
				localStorage.setItem(key, '1')
			} catch {
				// Storage refused: the toast may show again after a reopen.
			}
			toastManager.add({
				title: t('settingsScreen.updated', { version }),
				timeout: 10_000,
				actionProps: {
					children: t('settingsScreen.whatsNew'),
					onClick: openWhatsNew,
				},
			})
		}
		show()
		document.addEventListener('visibilitychange', show)
		return () => document.removeEventListener('visibilitychange', show)
	}, [update, t, told, openWhatsNew])

	return null
}
