import { type ReactNode, useEffect, useState } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { type Setting, SettingsList } from '@/components/sections/SettingsList'
import { Button } from '@/components/ui/button'
import { toastManager } from '@/components/ui/toast'
import {
	type Discoverability,
	errorMessage,
	type SettingsPatch,
	type Theme,
	type UpdateInfo,
	useClient,
	useSettings,
} from '@/core'
import { useTranslation } from '@/i18n'
import { IS_MOBILE, IS_TAURI, IS_WEB } from '@/lib/platform'
import { version } from '../../package.json'

const LINKS = [
	['webPromo.download', 'https://usewaft.app/#download'],
	['webPromo.privacy', 'https://usewaft.app/privacy'],
	['webPromo.source', 'https://github.com/Today20092/waft'],
] as const

// Rows match SettingsList so About reads as the same kind of card.
const ROW = 'flex items-center justify-between gap-3 px-4 py-3.5'

function Group({ label, children }: { label: string; children: ReactNode }) {
	return (
		<section className="flex flex-col gap-2">
			<h2 className="font-medium text-muted-foreground text-xs uppercase tracking-wide">
				{label}
			</h2>
			{children}
		</section>
	)
}

const DISCOVERABILITY = [
	'everyone',
	'contactsOnly',
	'off',
] as const satisfies readonly Discoverability[]
const THEMES = ['system', 'light', 'dark'] as const satisfies readonly Theme[]
const DISCOVERABILITY_LABELS = {
	everyone: 'settingsScreen.discoverabilityEveryone',
	contactsOnly: 'settingsScreen.discoverabilityContacts',
	off: 'settingsScreen.discoverabilityOff',
} as const
const THEME_LABELS = {
	system: 'settingsScreen.themeSystem',
	light: 'settingsScreen.themeLight',
	dark: 'settingsScreen.themeDark',
} as const

/**
 * A newer version, once the feed has one. The check fails quietly: offline, or
 * before the first release has published a feed. The desktop app only.
 */
function UpdateRow() {
	const { t } = useTranslation()
	const client = useClient()
	const [update, setUpdate] = useState<UpdateInfo | null>(null)
	const [installing, setInstalling] = useState(false)

	useEffect(() => {
		if (!IS_TAURI || IS_MOBILE) return
		let current = true
		client.checkForUpdate().then(
			(found) => current && setUpdate(found),
			() => {}
		)
		return () => {
			current = false
		}
	}, [client])

	if (!update) return null
	const install = () => {
		setInstalling(true)
		client.installUpdate().catch((e) => {
			setInstalling(false)
			toastManager.add({
				title: t('settingsScreen.updateFailed'),
				description: errorMessage(e),
				type: 'error',
			})
		})
	}
	return (
		<div className={ROW}>
			<span role="status" className="font-medium text-sm">
				{t('settingsScreen.updateAvailable', { version: update.version })}
			</span>
			<Button
				size="sm"
				className="rounded-full"
				disabled={installing}
				onClick={install}
			>
				{installing
					? t('settingsScreen.updating')
					: t('settingsScreen.updateRestart')}
			</Button>
		</div>
	)
}

/** Version and project links. */
function About() {
	const { t } = useTranslation()
	return (
		<div className="divide-y divide-border/60 rounded-3xl bg-muted/60">
			<div className={ROW}>
				<span className="font-medium text-sm">
					{t('settingsScreen.version')}
				</span>
				<span className="text-muted-foreground text-sm tabular-nums">
					{version}
				</span>
			</div>
			<UpdateRow />
			{IS_WEB && (
				<div className="px-4 py-3.5">
					<p className="text-muted-foreground text-sm">
						{t('webPromo.notice')}
					</p>
				</div>
			)}
			<div className="px-4 py-3.5">
				<nav
					aria-label={t('webPromo.linksLabel')}
					className="flex flex-wrap gap-x-4 gap-y-2 text-sm"
				>
					{LINKS.map(([label, href]) => (
						<a
							key={href}
							href={href}
							target="_blank"
							rel="noopener noreferrer"
							className="text-muted-foreground underline decoration-muted-foreground/40 underline-offset-4 transition-colors hover:text-foreground"
						>
							{t(label)}
						</a>
					))}
				</nav>
			</div>
		</div>
	)
}

/** One settings page, frequent first. Every value lives in the core's Settings. */
export function SettingsPage2() {
	const { t } = useTranslation()
	const client = useClient()
	const { data: settings, error } = useSettings()

	const patch = (value: SettingsPatch) =>
		void client.patchSettings(value).catch((e) =>
			toastManager.add({
				title: t('contacts.failed'),
				description: errorMessage(e),
				type: 'error',
			})
		)
	const clearHistory = () =>
		void client.clearHistory().then(
			() =>
				toastManager.add({
					title: t('settingsScreen.historyCleared'),
					type: 'success',
				}),
			(e) =>
				toastManager.add({
					title: t('contacts.failed'),
					description: errorMessage(e),
					type: 'error',
				})
		)

	if (!settings)
		return (
			<ScreenShell title={t('settingsScreen.title')} nav="settings">
				{error && (
					<p role="alert" className="text-destructive-foreground text-sm">
						{error}
					</p>
				)}
			</ScreenShell>
		)

	const receiving: Setting[] = [
		{
			kind: 'choice',
			label: t('settingsScreen.discoverability'),
			description: t('settingsScreen.discoverabilityHint'),
			value: settings.discoverability,
			options: DISCOVERABILITY.map((value) => ({
				value,
				label: t(DISCOVERABILITY_LABELS[value]),
			})),
			onChange: (value) => patch({ discoverability: value as Discoverability }),
		},
		{
			kind: 'toggle',
			label: t('settingsScreen.autoAccept'),
			description: t('settingsScreen.autoAcceptHint'),
			on: settings.autoAcceptFromMyDevices,
			onChange: (on) => patch({ autoAcceptFromMyDevices: on }),
		},
		{
			kind: 'toggle',
			label: t('settingsScreen.notifications'),
			on: settings.notifications,
			onChange: async (on) => {
				// The browser shows notifications only after the user allows them.
				if (on && IS_WEB && 'Notification' in window)
					await Notification.requestPermission()
				patch({ notifications: on })
			},
		},
	]

	return (
		<ScreenShell title={t('settingsScreen.title')} nav="settings">
			<Group label={t('settingsScreen.receiving')}>
				<SettingsList rows={receiving} />
			</Group>
			<Group label={t('settingsScreen.appearance')}>
				<SettingsList
					rows={[
						{
							kind: 'choice',
							label: t('settingsScreen.theme'),
							value: settings.theme,
							options: THEMES.map((value) => ({
								value,
								label: t(THEME_LABELS[value]),
							})),
							onChange: (value) => patch({ theme: value as Theme }),
						},
					]}
				/>
			</Group>
			<Group label={t('settingsScreen.app')}>
				<Button
					variant="ghost"
					className="self-start rounded-full text-destructive-foreground"
					onClick={clearHistory}
				>
					{t('settingsScreen.clearHistory')}
				</Button>
			</Group>
			<Group label={t('settingsScreen.about')}>
				<About />
			</Group>
		</ScreenShell>
	)
}
