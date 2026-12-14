import { CaretRightIcon, CheckIcon } from '@phosphor-icons/react'
import { type ReactNode, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { ConfirmSheet } from '@/components/sections/ConfirmSheet'
import { useFeedback } from '@/components/sections/FeedbackSheet'
import { holdingSummary } from '@/components/sections/HoldingSettings'
import { OfflineNetworkSheet } from '@/components/sections/OfflineNetworkSheet'
import { type Setting, SettingsList } from '@/components/sections/SettingsList'
import {
	needsAttention,
	PermissionList,
} from '@/components/sections/SetupSheet'
import {
	applyUpdate,
	installsByItself,
	updateActionKey,
} from '@/components/sections/UpdateNotice'
import { UsageSheet } from '@/components/sections/UsageCount'
import { useWhatsNew } from '@/components/sections/WhatsNewSheet'
import { Button } from '@/components/ui/button'
import { Spinner } from '@/components/ui/spinner'
import { Switch } from '@/components/ui/switch'
import { toastManager } from '@/components/ui/toast'
import {
	type Accent,
	type Discoverability,
	errorMessage,
	type SettingsPatch,
	type Theme,
	type UpdateInfo,
	useClient,
	useHolding,
	usePermissions,
	useSettings,
	useUpdate,
} from '@/core'
import { useOpenAtLogin } from '@/hooks/useOpenAtLogin'
import { useTranslation } from '@/i18n'
import { ACCENTS } from '@/lib/accent'
import { folderLabel } from '@/lib/format'
import {
	IS_ANDROID,
	IS_MOBILE,
	IS_TAURI,
	IS_WEB,
	openInBrowser,
} from '@/lib/platform'
import { cn } from '@/lib/utils'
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
const NOTIFY = ['all', 'attention', 'off'] as const
const NOTIFY_LABELS = {
	all: 'settingsScreen.notifyAll',
	attention: 'settingsScreen.notifyAttention',
	off: 'settingsScreen.notifyOff',
} as const
const NOTIFY_HINTS = {
	all: 'settingsScreen.notifyAllHint',
	attention: 'settingsScreen.notifyAttentionHint',
	off: 'settingsScreen.notifyOffHint',
} as const
const THEME_LABELS = {
	system: 'settingsScreen.themeSystem',
	light: 'settingsScreen.themeLight',
	dark: 'settingsScreen.themeDark',
} as const

/**
 * A newer version, once the feed has one: installed in place on desktop,
 * by itself when Waft is idle if `automatic`, and on Android outside Play
 * through Android's installer, with the release page offered once that fails. The check fails quietly: offline, or before the first stable release
 * has published a feed.
 */
function UpdateRow({
	update,
	automatic,
}: {
	update: UpdateInfo | null
	automatic: boolean
}) {
	const { t } = useTranslation()
	const client = useClient()
	const [installing, setInstalling] = useState(false)

	if (!update?.available) return null
	const { version, state } = update
	if (state?.kind === 'failed') {
		return (
			<div className={`${ROW} flex-wrap`}>
				{/* basis-56: on a phone the buttons wrap below the reason instead of squeezing it. */}
				<span role="status" className="min-w-0 grow basis-56">
					<span className="block font-medium text-sm">
						{t('settingsScreen.updateCouldNot', { version })}
					</span>
					<span className="block text-muted-foreground text-xs">
						{state.reason}
					</span>
				</span>
				<div className="ml-auto flex flex-wrap justify-end gap-2">
					{update.downloadUrl && (
						<Button
							size="sm"
							variant="ghost"
							className="rounded-full"
							onClick={() => void openInBrowser(update.downloadUrl ?? '')}
						>
							{t('settingsScreen.updateFromGithub')}
						</Button>
					)}
					<Button
						size="sm"
						variant="outline"
						className="rounded-full"
						onClick={() => void client.installUpdate().catch(() => {})}
					>
						{t('settingsScreen.updateTryAgain')}
					</Button>
				</div>
			</div>
		)
	}
	if (installsByItself(update, automatic) && state) {
		return (
			<div className={ROW}>
				<span role="status" className="font-medium text-sm">
					{state.kind === 'ready'
						? t('settingsScreen.updateReady', { version })
						: t('settingsScreen.updateDownloading', { version })}
				</span>
				{state.kind === 'ready' && (
					<Button
						size="sm"
						variant="ghost"
						className="rounded-full"
						disabled={installing}
						onClick={() => {
							setInstalling(true)
							client.installUpdate().catch((e) => {
								setInstalling(false)
								toastManager.add({
									title: t('settingsScreen.updateFailed'),
									description: errorMessage(e),
									type: 'error',
								})
							})
						}}
					>
						{installing
							? t('settingsScreen.updating')
							: t('settingsScreen.updateRestartNow')}
					</Button>
				)}
			</div>
		)
	}
	// Android: busy only while downloading. Once Android's installer has the
	// APK, a tap starts again, in case its confirm screen was left unanswered.
	const busy = IS_ANDROID ? state?.kind === 'downloading' : installing
	const install = () => {
		// A download only opens the browser, so the button stays usable.
		if (!update.downloadUrl) setInstalling(true)
		applyUpdate(client, update).catch((e) => {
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
				disabled={busy}
				onClick={install}
			>
				{state?.kind === 'downloading' && typeof state.percent === 'number'
					? t('settingsScreen.updatePercent', { percent: state.percent })
					: busy
						? t('settingsScreen.updating')
						: t(updateActionKey(update))}
			</Button>
		</div>
	)
}

/** Open at login as a switch; nothing where there is no such switch. */
function useOpenAtLoginSetting(): Setting | null {
	const { t } = useTranslation()
	const { on, set } = useOpenAtLogin()
	if (on === null) return null
	return {
		kind: 'toggle',
		label: t('settingsScreen.openAtLogin'),
		description: t('settingsScreen.openAtLoginHint'),
		on,
		onChange: set,
	}
}

/** Six accent circles, each in the shade it takes in the current theme. */
function AccentPicker({
	value,
	onChange,
}: {
	value: Accent
	onChange: (accent: Accent) => void
}) {
	const { t } = useTranslation()
	return (
		<fieldset className="flex min-w-0 flex-col gap-3 rounded-3xl border-0 bg-muted/60 px-4 py-3.5">
			<legend className="float-left font-medium text-sm">
				{t('settingsScreen.accent')}
			</legend>
			<div className="flex flex-wrap gap-3">
				{(Object.keys(ACCENTS) as Accent[]).map((accent) => (
					<button
						key={accent}
						type="button"
						aria-pressed={value === accent}
						aria-label={t(ACCENT_LABELS[accent])}
						onClick={() => onChange(accent)}
						style={
							{
								'--swatch': ACCENTS[accent].light,
								'--swatch-dark': ACCENTS[accent].dark,
							} as React.CSSProperties
						}
						className={cn(
							'grid size-9 place-items-center rounded-full bg-(--swatch) text-white ring-offset-2 ring-offset-background transition-shadow focus-visible:outline-2 focus-visible:outline-ring forced-color-adjust-none dark:bg-(--swatch-dark) dark:text-background',
							value === accent && 'ring-2 ring-foreground'
						)}
					>
						{value === accent && <CheckIcon weight="bold" className="size-4" />}
					</button>
				))}
			</div>
		</fieldset>
	)
}

const ACCENT_LABELS = {
	periwinkle: 'settingsScreen.accentPeriwinkle',
	teal: 'settingsScreen.accentTeal',
	green: 'settingsScreen.accentGreen',
	orange: 'settingsScreen.accentOrange',
	rose: 'settingsScreen.accentRose',
	violet: 'settingsScreen.accentViolet',
} as const satisfies Record<Accent, string>

/**
 * This version, whether it is the newest, and "Check now". The answer shows
 * on the line under "Version", where the person is looking; a newer version
 * shows in the update row below it.
 */
function VersionRow({
	update,
	checkNow,
}: {
	update: UpdateInfo | null
	checkNow: () => Promise<UpdateInfo | null>
}) {
	const { t } = useTranslation()
	const [check, setCheck] = useState<'idle' | 'checking' | 'done' | 'failed'>(
		'idle'
	)
	// Desktop always; a phone only once its first check answered (a Play install never does).
	const offered = IS_TAURI && (!IS_MOBILE || update !== null)
	const run = () => {
		setCheck('checking')
		checkNow().then(
			() => setCheck('done'),
			() => setCheck('failed')
		)
	}
	const status =
		check === 'failed'
			? t('settingsScreen.checkFailed')
			: update && !update.available
				? t(
						check === 'done'
							? 'settingsScreen.upToDateNow'
							: 'settingsScreen.upToDate'
					)
				: null
	return (
		<div className={ROW}>
			<span className="min-w-0 flex-1">
				<span className="block font-medium text-sm">
					{t('settingsScreen.version')}
				</span>
				<span
					role="status"
					className="block text-muted-foreground text-xs tabular-nums"
				>
					{version}
					{status && ` · ${status}`}
				</span>
			</span>
			{offered && !update?.available && (
				<Button
					size="sm"
					variant="outline"
					className="rounded-full"
					disabled={check === 'checking'}
					onClick={run}
				>
					{check === 'checking' ? (
						<>
							<Spinner />
							{t('settingsScreen.checking')}
						</>
					) : (
						t('settingsScreen.checkNow')
					)}
				</Button>
			)}
		</div>
	)
}

/** Version, updates and project links. */
function About({
	automatic,
	onAutomatic,
}: {
	/** Install updates automatically; undefined until Settings load. */
	automatic: boolean | undefined
	onAutomatic: (on: boolean) => void
}) {
	const { t } = useTranslation()
	const [update, checkNow] = useUpdate()
	const openWhatsNew = useWhatsNew()
	// Desktop only: phones and the browser update another way.
	const desktop = IS_TAURI && !IS_MOBILE && automatic !== undefined
	const manualOnly = update?.manualOnly ?? null
	return (
		<div className="divide-y divide-border/60 rounded-3xl bg-muted/60">
			<VersionRow update={update} checkNow={checkNow} />
			<UpdateRow update={update} automatic={automatic ?? false} />
			<button
				type="button"
				className={cn(
					ROW,
					'w-full text-left focus-visible:outline-2 focus-visible:outline-ring'
				)}
				onClick={openWhatsNew}
			>
				<span className="min-w-0 flex-1">
					<span className="block font-medium text-sm">
						{t('settingsScreen.whatsNew')}
					</span>
					<span className="block text-muted-foreground text-xs">
						{t('settingsScreen.whatsNewHint')}
					</span>
				</span>
				<CaretRightIcon aria-hidden className="size-4 text-muted-foreground" />
			</button>
			{desktop && (
				<div className={ROW}>
					<span className="min-w-0 flex-1">
						<span className="block font-medium text-sm">
							{t('settingsScreen.installAutomatically')}
						</span>
						<span className="block text-muted-foreground text-xs">
							{manualOnly ?? t('settingsScreen.installAutomaticallyHint')}
						</span>
					</span>
					<Switch
						checked={automatic && !manualOnly}
						disabled={!!manualOnly}
						onCheckedChange={onAutomatic}
						aria-label={t('settingsScreen.installAutomatically')}
					/>
				</div>
			)}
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

/** One settings page, frequent first. Every value lives in the core's Settings, except Open at login, which the OS keeps. */
export function SettingsPage() {
	const { t } = useTranslation()
	const client = useClient()
	const { data: settings, error } = useSettings()
	const { permissions, ask: askPermission } = usePermissions()
	const holding = useHolding()
	const navigate = useNavigate()
	const openAtLogin = useOpenAtLoginSetting()
	const openFeedback = useFeedback()
	const [seeingUsage, setSeeingUsage] = useState(false)
	const [offline, setOffline] = useState(false)

	const patch = (value: SettingsPatch) =>
		void client.patchSettings(value).catch((e) =>
			toastManager.add({
				title: t('contacts.failed'),
				description: errorMessage(e),
				type: 'error',
			})
		)
	const [confirmClear, setConfirmClear] = useState(false)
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

	const saveTo = settings.downloadDir
	const pickSaveFolder = async () => {
		const path = await client.pickFolder().catch(() => null)
		if (path) patch({ downloadDir: { kind: 'path', path } })
	}
	const notify = !settings.notifications
		? 'off'
		: settings.notifyAttentionOnly
			? 'attention'
			: 'all'
	const setNotify = async (value: string) => {
		// The browser shows notifications only after the user allows them.
		if (IS_WEB && value !== 'off') await askPermission('notifications')
		const refused =
			IS_WEB &&
			'Notification' in window &&
			Notification.permission !== 'granted'
		patch({
			notifications: value !== 'off' && !refused,
			notifyAttentionOnly: value === 'attention',
		})
	}
	// Android asks only now, when the user wants it.
	const setBluetooth = async (on: boolean) => {
		if (on && (await askPermission('bluetooth'))?.bluetooth !== 'granted')
			return
		patch({ bluetoothNearby: on })
	}
	const receiving: Setting[] = [
		// The browser saves where the Receive screen picks; desktop and Android here too.
		...(IS_WEB
			? []
			: [
					{
						kind: 'choice',
						label: t('settingsScreen.saveTo'),
						value: saveTo.kind,
						options: [
							{ value: 'default', label: t('receiveScreen.downloads') },
							...(saveTo.kind === 'path'
								? [{ value: 'path', label: folderLabel(saveTo.path) }]
								: []),
							{ value: 'choose', label: t('settingsScreen.saveToOther') },
						],
						onChange: (value) => {
							if (value === 'default')
								patch({ downloadDir: { kind: 'default' } })
							if (value === 'choose') void pickSaveFolder()
						},
					} satisfies Setting,
				]),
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
		// Only desktops hold sends for others (ADR 0013).
		...(holding?.available
			? [
					{
						kind: 'value',
						label: t('holding.title'),
						value: holdingSummary(holding, settings, t) ?? '',
						onClick: () => navigate('/settings/holding'),
					} satisfies Setting,
				]
			: []),
		...(IS_TAURI
			? [
					{
						kind: 'value',
						label: t('appAccess.title'),
						description: t('appAccess.hint'),
						value: '',
						onClick: () => navigate('/settings/apps'),
					} satisfies Setting,
				]
			: []),
		...(permissions?.bluetooth
			? [
					{
						kind: 'toggle',
						label: t('bluetooth.setting'),
						description: t(
							permissions.bluetooth === 'unsupported'
								? 'bluetooth.unsupported'
								: 'bluetooth.settingHint'
						),
						on: settings.bluetoothNearby && permissions.bluetooth === 'granted',
						disabled: permissions.bluetooth === 'unsupported',
						onChange: (on) => void setBluetooth(on),
					} satisfies Setting,
				]
			: []),
		...(IS_ANDROID
			? [
					{
						kind: 'value',
						label: t('offline.setting'),
						description: t('offline.settingHint'),
						value: '',
						onClick: () => setOffline(true),
					} satisfies Setting,
				]
			: []),
		{
			kind: 'toggle',
			label: t('settingsScreen.autoAccept'),
			description: t('settingsScreen.autoAcceptHint'),
			on: settings.autoAcceptFromMyDevices,
			onChange: (on) => patch({ autoAcceptFromMyDevices: on }),
		},
		{
			kind: 'choice',
			label: t('settingsScreen.notifications'),
			description: t(
				// The phone apps list a refused permission below, with a way to ask.
				IS_WEB && permissions?.notifications === 'blocked'
					? 'settingsScreen.notificationsBlocked'
					: NOTIFY_HINTS[notify]
			),
			value: notify,
			options: NOTIFY.map((value) => ({
				value,
				label: t(NOTIFY_LABELS[value]),
			})),
			onChange: (value) => void setNotify(value),
		},
		{
			kind: 'toggle',
			label: t('settingsScreen.notifyPrivate'),
			description: t('settingsScreen.notifyPrivateHint'),
			on: settings.notifyPrivate,
			onChange: (on) => patch({ notifyPrivate: on }),
		},
		{
			kind: 'toggle',
			label: t('settingsScreen.sounds'),
			description: t('settingsScreen.soundsHint'),
			on: settings.sounds,
			onChange: (on) => patch({ sounds: on }),
		},
		// The haptics plugin exists only in the phone apps.
		...(IS_TAURI && IS_MOBILE
			? [
					{
						kind: 'toggle',
						label: t('settingsScreen.haptics'),
						description: t('settingsScreen.hapticsHint'),
						on: settings.haptics,
						onChange: (on) => patch({ haptics: on }),
					} satisfies Setting,
				]
			: []),
		// Only Android with Play services wakes by push (ADR 0016); without them it stays always-on.
		...(permissions?.pushWake
			? [
					{
						kind: 'toggle',
						label: t('settingsScreen.wakeByPush'),
						description: t('settingsScreen.wakeByPushHint'),
						on: settings.wakeByPush,
						onChange: (on) => patch({ wakeByPush: on }),
					} satisfies Setting,
				]
			: []),
	]

	return (
		<ScreenShell title={t('settingsScreen.title')} nav="settings">
			<Group label={t('settingsScreen.receiving')}>
				<SettingsList rows={receiving} />
				{IS_ANDROID && (
					<OfflineNetworkSheet
						open={offline}
						onClose={() => setOffline(false)}
					/>
				)}
			</Group>
			{/* Only while something is off: the app can't revoke a permission, only the system can. */}
			{IS_TAURI && permissions && needsAttention(permissions) && (
				<Group label={t('settingsScreen.permissions')}>
					<PermissionList permissions={permissions} onAsk={askPermission} />
				</Group>
			)}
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
				<AccentPicker
					value={settings.accent}
					onChange={(accent) => patch({ accent })}
				/>
			</Group>
			<Group label={t('settingsScreen.app')}>
				{openAtLogin && <SettingsList rows={[openAtLogin]} />}
				<Button
					variant="ghost"
					className="self-start rounded-full text-destructive-foreground"
					onClick={() => setConfirmClear(true)}
				>
					{t('settingsScreen.clearHistory')}
				</Button>
				<ConfirmSheet
					open={confirmClear}
					onOpenChange={setConfirmClear}
					title={t('settingsScreen.clearHistoryTitle')}
					body={t('settingsScreen.clearHistoryBody')}
					action={t('settingsScreen.clearHistory')}
					onConfirm={clearHistory}
				/>
			</Group>
			<Group label={t('settingsScreen.help')}>
				<SettingsList
					rows={[
						{
							kind: 'value',
							label: t('settingsScreen.sendFeedback'),
							description: t('settingsScreen.sendFeedbackHint'),
							value: '',
							onClick: () => openFeedback(),
						},
						// The web app never sends the count.
						...(IS_TAURI
							? ([
									{
										kind: 'toggle',
										label: t('usage.setting'),
										description: t('usage.settingHint'),
										on: settings.usageCounts === true,
										onChange: (on) => patch({ usageCounts: on }),
									},
									{
										kind: 'value',
										label: t('usage.seeWhat'),
										value: '',
										onClick: () => setSeeingUsage(true),
									},
								] satisfies Setting[])
							: []),
					]}
				/>
				<UsageSheet open={seeingUsage} onClose={() => setSeeingUsage(false)} />
			</Group>
			<Group label={t('settingsScreen.about')}>
				<About
					automatic={settings?.installUpdatesAutomatically}
					onAutomatic={(on) => patch({ installUpdatesAutomatically: on })}
				/>
			</Group>
		</ScreenShell>
	)
}
