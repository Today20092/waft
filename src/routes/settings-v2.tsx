import type { ReactNode } from 'react'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { type Setting, SettingsList } from '@/components/sections/SettingsList'
import { Button } from '@/components/ui/button'
import {
	Frame,
	FrameDescription,
	FramePanel,
	FrameTitle,
} from '@/components/ui/frame'
import { toastManager } from '@/components/ui/toast'
import {
	type Discoverability,
	errorMessage,
	type SettingsPatch,
	type Theme,
	useClient,
	useSettings,
} from '@/core'
import { useTranslation } from '@/i18n'
import { IS_WEB } from '@/lib/platform'

const VERSION = '0.1.0'
// TODO(waft): the website and download links once they exist.
const REPO_URL = 'https://github.com/Today20092/waft'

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

/** Cycles to the next option, for value rows without a picker yet. */
function next<T>(options: readonly T[], current: T): T {
	return options[(options.indexOf(current) + 1) % options.length] as T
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

/** Version and project links. */
function About() {
	const { t } = useTranslation()
	return (
		<Frame>
			<FramePanel className="flex items-center justify-between gap-3">
				<FrameTitle>{t('settingsScreen.version')}</FrameTitle>
				<span className="text-muted-foreground text-sm tabular-nums">
					{VERSION}
				</span>
			</FramePanel>
			{IS_WEB && (
				<FramePanel>
					<FrameDescription>{t('webPromo.notice')}</FrameDescription>
				</FramePanel>
			)}
			<FramePanel>
				<nav
					aria-label={t('webPromo.linksLabel')}
					className="flex flex-wrap gap-x-4 gap-y-2 text-sm"
				>
					<a
						href={REPO_URL}
						target="_blank"
						rel="noopener noreferrer"
						className="text-muted-foreground underline decoration-muted-foreground/40 underline-offset-4 transition-colors hover:text-foreground"
					>
						{t('webPromo.source')}
					</a>
				</nav>
			</FramePanel>
		</Frame>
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

	// TODO(waft): proper pickers (radio sheets) instead of tap-to-cycle value rows.
	const receiving: Setting[] = [
		{
			kind: 'value',
			label: t('settingsScreen.discoverability'),
			description: t('settingsScreen.discoverabilityHint'),
			value: t(DISCOVERABILITY_LABELS[settings.discoverability]),
			onClick: () =>
				patch({
					discoverability: next(DISCOVERABILITY, settings.discoverability),
				}),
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
			onChange: (on) => patch({ notifications: on }),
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
							kind: 'value',
							label: t('settingsScreen.theme'),
							value: t(THEME_LABELS[settings.theme]),
							onClick: () => patch({ theme: next(THEMES, settings.theme) }),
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
