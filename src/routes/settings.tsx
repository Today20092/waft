import {
	CaretDownIcon,
	CaretRightIcon,
	CheckIcon,
	DevicesIcon,
	type Icon,
	InfoIcon,
	PaletteIcon,
	PlugsConnectedIcon,
	QuestionIcon,
	ShieldCheckIcon,
	WifiHighIcon,
} from '@phosphor-icons/react'
import { type ReactNode, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { ScreenShell } from '@/components/layouts/ScreenShell'
import { ConfirmSheet } from '@/components/sections/ConfirmSheet'
import { useFeedback } from '@/components/sections/FeedbackSheet'
import { holdingSummary } from '@/components/sections/HoldingSettings'
import { LogSheet } from '@/components/sections/LogSheet'
import { OfflineNetworkSheet } from '@/components/sections/OfflineNetworkSheet'
import { type Setting, SettingsList } from '@/components/sections/SettingsList'
import {
	needsAttention,
	PermissionList,
} from '@/components/sections/SetupSheet'
import { SettingsHighlights } from '@/components/sections/settings/SettingsHighlights'
import { applyUpdate } from '@/components/sections/UpdateNotice'
import { UsageSheet } from '@/components/sections/UsageCount'
import { type UpdateCheck, VersionRow } from '@/components/sections/VersionRow'
import { useWhatsNew } from '@/components/sections/WhatsNewSheet'
import { Switch } from '@/components/ui/switch'
import { toastManager } from '@/components/ui/toast'
import {
	type Accent,
	errorMessage,
	type SettingsPatch,
	type Theme,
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
import { IS_ANDROID, IS_MOBILE, IS_TAURI, IS_WEB } from '@/lib/platform'
import { cn } from '@/lib/utils'
import { version } from '../../package.json'

const LINKS = [
	['webPromo.download', 'https://usewaft.app/#download'],
	['webPromo.privacy', 'https://usewaft.app/privacy'],
	['webPromo.source', 'https://github.com/Today20092/waft'],
] as const

// Rows match SettingsList so About reads as the same kind of card.
const ROW = 'flex items-center justify-between gap-3 px-4 py-3.5'

function Group({
	label,
	icon: Picture,
	hint,
	value,
	children,
}: {
	label: string
	icon: Icon
	hint?: string
	value?: ReactNode
	children: ReactNode
}) {
	return (
		<details className="group">
			<summary className="flex min-h-14 cursor-pointer list-none items-center gap-3 rounded-3xl px-4 py-3 text-sm focus-visible:outline-2 focus-visible:outline-ring [&::-webkit-details-marker]:hidden">
				<Picture
					aria-hidden
					weight="duotone"
					className="hidden size-6 shrink-0 text-primary @min-[16rem]/settings:block"
				/>
				<h2 className="min-w-0 flex-1 font-semibold">
					{label}
					{hint && (
						<span className="block font-normal text-muted-foreground text-xs group-open:hidden">
							{hint}
						</span>
					)}
				</h2>
				{value && (
					<span className="hidden text-muted-foreground text-xs @min-[16rem]/settings:block">
						{value}
					</span>
				)}
				<CaretDownIcon
					aria-hidden
					className="size-4 shrink-0 text-muted-foreground group-open:rotate-180"
				/>
			</summary>
			{children}
		</details>
	)
}
const THEMES = ['system', 'light', 'dark'] as const satisfies readonly Theme[]
const THEME_LABELS = {
	system: 'settingsScreen.themeSystem',
	light: 'settingsScreen.themeLight',
	dark: 'settingsScreen.themeDark',
} as const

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
	const [update, checkNow, failed] = useUpdate()
	const openWhatsNew = useWhatsNew()
	const client = useClient()
	const [check, setCheck] = useState<Exclude<UpdateCheck, 'failed'>>('idle')
	const [installing, setInstalling] = useState(false)
	const lookNow = () => {
		setCheck('checking')
		checkNow().then(
			() => setCheck('done'),
			() => setCheck('idle')
		)
	}
	const apply = () => {
		if (!update) return
		// Trying again reports in the row, not in a toast.
		if (update.state?.kind === 'failed')
			return void client.installUpdate().catch(() => {})
		// A download only opens the browser, so the button stays usable.
		if (!update.downloadUrl) setInstalling(true)
		applyUpdate(client, update)
			.catch((e) =>
				toastManager.add({
					title: t('settingsScreen.updateFailed'),
					description: errorMessage(e),
					type: 'error',
				})
			)
			// Still here, so it didn't restart: offer it again.
			.finally(() => setInstalling(false))
	}
	// Desktop only: phones and the browser update another way.
	const desktop = IS_TAURI && !IS_MOBILE && automatic !== undefined
	const manualOnly = update?.manualOnly ?? null
	const hint =
		update?.state?.kind === 'failed'
			? t('settingsScreen.updateFailed')
			: update?.available
				? t('settingsScreen.newVersion')
				: failed
					? t('settingsScreen.checkFailedSummary')
					: undefined
	return (
		<Group
			label={t('settingsScreen.about')}
			icon={InfoIcon}
			value={version}
			hint={hint}
		>
			<div className="divide-y divide-border/60 rounded-3xl bg-muted/60">
				<VersionRow
					version={version}
					update={update}
					automatic={automatic ?? false}
					check={failed && check !== 'checking' ? 'failed' : check}
					installing={installing}
					// Desktop always; a phone only once its first check answered or failed (a Play install does neither).
					offered={IS_TAURI && (!IS_MOBILE || update !== null || failed)}
					onCheck={lookNow}
					onApply={apply}
				/>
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
					<CaretRightIcon
						aria-hidden
						className="size-4 text-muted-foreground"
					/>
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
		</Group>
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
	const [sharingLog, setSharingLog] = useState(false)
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

	const connections: Setting[] = [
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
		...(IS_TAURI && IS_ANDROID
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

		// Only Android with Play services wakes by push (ADR 0016); without them it stays always-on.
		...(permissions?.pushWake
			? [
					{
						kind: 'toggle',
						label: t('settingsScreen.wakeByPush'),
						description: t(
							settings.wakeByPush
								? 'settingsScreen.wakeByPushOn'
								: 'settingsScreen.wakeByPushOff'
						),
						on: settings.wakeByPush,
						onChange: (on) => patch({ wakeByPush: on }),
					} satisfies Setting,
				]
			: []),
	]
	const folder: Setting | undefined = IS_WEB
		? undefined
		: {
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
					if (value === 'default') patch({ downloadDir: { kind: 'default' } })
					if (value === 'choose') void pickSaveFolder()
				},
			}
	return (
		<ScreenShell title={t('settingsScreen.title')} nav="settings">
			<SettingsHighlights
				settings={settings}
				patch={patch}
				onNotify={setNotify}
				blocked={permissions?.notifications === 'blocked'}
				folder={folder}
				haptics={IS_TAURI && IS_MOBILE}
			>
				<div className="divide-y divide-border/60 rounded-3xl bg-muted/60 [&>section>ul]:bg-transparent">
					<SettingsList
						rows={[
							{
								kind: 'toggle',
								icon: DevicesIcon,
								label: t('settingsScreen.autoAccept'),
								description: t('settingsScreen.autoAcceptHint'),
								on: settings.autoAcceptFromMyDevices,
								onChange: (on) => patch({ autoAcceptFromMyDevices: on }),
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
							...(openAtLogin ? [openAtLogin] : []),
							...(IS_TAURI
								? [
										{
											kind: 'value',
											label: t('appAccess.title'),
											icon: PlugsConnectedIcon,
											value: '',
											onClick: () => navigate('/settings/apps'),
										} satisfies Setting,
									]
								: []),
						]}
					/>
					{IS_TAURI && permissions && needsAttention(permissions) && (
						<section>
							<h2 className="px-4 pt-3 font-semibold text-sm">
								{t('settingsScreen.permissions')}
							</h2>
							<PermissionList permissions={permissions} onAsk={askPermission} />
						</section>
					)}
					{connections.length > 0 && (
						<Group
							label={t('settingsScreen.connections')}
							icon={WifiHighIcon}
							hint={IS_ANDROID ? t('offline.setting') : undefined}
						>
							<SettingsList rows={connections} />
						</Group>
					)}
					<Group
						label={t('settingsScreen.appearance')}
						icon={PaletteIcon}
						value={
							<span className="flex items-center gap-3">
								{t(THEME_LABELS[settings.theme])}
								<span
									aria-hidden
									className="hidden -space-x-1.5 @min-[20rem]/settings:flex"
								>
									{Object.values(ACCENTS).map((accent) => (
										<span
											key={accent.light}
											className="size-4 rounded-full ring-2 ring-card"
											style={{ backgroundColor: accent.dark }}
										/>
									))}
								</span>
							</span>
						}
					>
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
				</div>
				<div className="divide-y divide-border/60 rounded-3xl bg-muted/60">
					<Group label={t('settingsScreen.privacy')} icon={ShieldCheckIcon}>
						<SettingsList
							rows={[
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
								{
									kind: 'value',
									label: t('settingsScreen.clearHistory'),
									value: '',
									destructive: true,
									onClick: () => setConfirmClear(true),
								},
							]}
						/>
					</Group>
					<Group label={t('settingsScreen.help')} icon={QuestionIcon}>
						<SettingsList
							rows={[
								{
									kind: 'value',
									label: t('settingsScreen.sendFeedback'),
									description: t('settingsScreen.sendFeedbackHint'),
									value: '',
									onClick: () => openFeedback(),
								},
								...(IS_TAURI
									? ([
											{
												kind: 'value',
												label: t('settingsScreen.shareLog'),
												description: t('settingsScreen.shareLogHint'),
												value: '',
												onClick: () => setSharingLog(true),
											},
										] satisfies Setting[])
									: []),
							]}
						/>
					</Group>
					<About
						automatic={settings.installUpdatesAutomatically}
						onAutomatic={(on) => patch({ installUpdatesAutomatically: on })}
					/>
				</div>
			</SettingsHighlights>
			<ConfirmSheet
				open={confirmClear}
				onOpenChange={setConfirmClear}
				title={t('settingsScreen.clearHistoryTitle')}
				body={t('settingsScreen.clearHistoryBody')}
				action={t('settingsScreen.clearHistory')}
				onConfirm={clearHistory}
			/>

			{IS_TAURI && IS_ANDROID && (
				<OfflineNetworkSheet open={offline} onClose={() => setOffline(false)} />
			)}

			<LogSheet open={sharingLog} onClose={() => setSharingLog(false)} />
			<UsageSheet open={seeingUsage} onClose={() => setSeeingUsage(false)} />
		</ScreenShell>
	)
}
