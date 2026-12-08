import { useEffect, useState } from 'react'
import { toastManager } from '@/components/ui/toast'
import {
	type UpdateInfo,
	useClient,
	useSettings,
	useUpdate,
	type WaftClient,
} from '@/core'
import { useTranslation } from '@/i18n'
import { openInBrowser } from '@/lib/platform'
import { useWhatsNew } from './WhatsNewSheet'

/**
 * Installs a desktop update in place and restarts, or opens the download page
 * for one installed by hand (Android outside Play).
 */
export async function applyUpdate(client: WaftClient, update: UpdateInfo) {
	if (update.downloadUrl) return openInBrowser(update.downloadUrl)
	return client.installUpdate()
}

/** The action that applies an update: restart in place, or download it. */
export const updateActionKey = (update: UpdateInfo) =>
	update.downloadUrl
		? ('settingsScreen.updateDownload' as const)
		: ('settingsScreen.updateRestart' as const)

/**
 * Whether the update installs by itself when Waft is idle: a desktop install
 * that can update unattended, with the setting on. Not once it has waited two
 * days (the window never left the screen): then someone has to act on it.
 */
export const installsByItself = (update: UpdateInfo, automatic: boolean) =>
	!update.downloadUrl && !update.manualOnly && automatic && !update.overdue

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
					void applyUpdate(client, update).catch(() => {
						toastManager.add({
							title: t('settingsScreen.updateFailed'),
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
		const show = () => {
			if (document.visibilityState !== 'visible' || told.has('updated')) return
			told.add('updated')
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
