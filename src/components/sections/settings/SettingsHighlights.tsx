import {
	BellRingingIcon,
	BellSlashIcon,
	CaretDownIcon,
	CheckIcon,
	EyeSlashIcon,
	type Icon,
	SpeakerHighIcon,
	UserCheckIcon,
	UsersThreeIcon,
	VibrateIcon,
	WarningCircleIcon,
} from '@phosphor-icons/react'
import { type ReactNode, useState } from 'react'
import { RadioGroup, RadioPrimitive } from '@/components/ui/radio-group'
import type { Settings, SettingsPatch } from '@/core'
import { useTranslation } from '@/i18n'
import { IS_WEB } from '@/lib/platform'
import { cn } from '@/lib/utils'
import { type Setting, SettingsList } from '../SettingsList'
import { NotificationPreview } from './NotificationPreview'
import { AudienceArt, BellArt, FolderArt } from './SettingsArt'

const levels = {
	all: [
		'settingsScreen.notifyAll',
		'settingsScreen.notifyAllHint',
		BellRingingIcon,
	],
	attention: [
		'settingsScreen.notifyAttention',
		'settingsScreen.notifyAttentionHint',
		WarningCircleIcon,
	],
	off: [
		'settingsScreen.notifyOff',
		'settingsScreen.notifyOffHint',
		BellSlashIcon,
	],
} as const
type Level = keyof typeof levels

export function SettingsChoices<T extends string>({
	label,
	options,
	value,
	select,
}: {
	label: string
	options: readonly (readonly [T, string, Icon])[]
	value: T
	select: (choice: T) => void
}) {
	return (
		<RadioGroup
			aria-label={label}
			value={value}
			onValueChange={(choice) => {
				const selected = options.find(([id]) => id === choice)
				if (selected) select(selected[0])
			}}
			className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,5rem),1fr))] gap-2"
		>
			{options.map(([id, text, Picture]) => (
				<RadioPrimitive.Root
					key={id}
					value={id}
					className="relative flex min-h-17 cursor-pointer flex-col items-center justify-center gap-1 rounded-xl bg-background px-1 py-2 text-center font-semibold text-muted-foreground text-[0.8125rem] data-checked:bg-primary/10 data-checked:text-foreground data-checked:ring-2 data-checked:ring-primary focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-ring"
				>
					<Picture
						aria-hidden
						className={cn('size-6', id === value && 'text-primary')}
					/>
					{text}
					<RadioPrimitive.Indicator className="absolute top-1 right-1 rounded-full bg-primary p-0.5 text-primary-foreground">
						<CheckIcon aria-hidden weight="bold" className="size-3" />
					</RadioPrimitive.Indicator>
				</RadioPrimitive.Root>
			))}
		</RadioGroup>
	)
}

function Tile({
	label,
	value,
	expanded,
	toggle,
	children,
}: {
	label: string
	value: string
	expanded: boolean
	toggle: () => void
	children: ReactNode
}) {
	return (
		<button
			type="button"
			aria-expanded={expanded}
			onClick={toggle}
			className="relative flex min-w-0 flex-1 flex-col items-start rounded-3xl bg-muted/60 px-3 pt-3 pb-4 text-left text-sm hover:bg-muted aria-expanded:bg-primary/10 aria-expanded:ring-2 aria-expanded:ring-primary focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-ring"
		>
			{children}
			<CaretDownIcon
				aria-hidden
				className={cn(
					'absolute top-4 right-3 size-4 text-muted-foreground',
					expanded && 'rotate-180 text-primary'
				)}
			/>
			<span className="font-semibold">{label}</span>
			<span className="wrap-anywhere text-muted-foreground text-[0.8125rem]">
				{value}
			</span>
		</button>
	)
}

export function SettingsHighlights({
	settings,
	patch,
	onNotify,
	blocked,
	folder,
	haptics,
	children,
}: {
	settings: Settings
	patch: (value: SettingsPatch) => void
	onNotify: (value: Level) => void
	blocked: boolean
	folder?: Extract<Setting, { kind: 'choice' }>
	haptics: boolean
	children: ReactNode
}) {
	const { t } = useTranslation()
	const [panel, setPanel] = useState<'folder' | 'notifications' | null>(null)
	const level: Level = !settings.notifications
		? 'off'
		: settings.notifyAttentionOnly
			? 'attention'
			: 'all'
	const audience = t('settingsScreen.discoverability')
	const notifications = t('settingsScreen.notifications')

	const showNotifications = panel === 'notifications'
	return (
		<div className="@container/settings">
			<div className="mx-auto grid max-w-xl grid-cols-1 items-start gap-4 wrap-anywhere @min-[40rem]/settings:max-w-3xl @min-[40rem]/settings:grid-cols-2">
				<div className="flex min-w-0 flex-col gap-3">
					<section className="rounded-3xl bg-muted/60 p-3 text-center @sm/settings:p-4">
						<h2 className="font-bold text-base">{audience}</h2>
						<AudienceArt value={settings.discoverability} />
						<SettingsChoices
							label={audience}
							options={[
								[
									'everyone',
									t('settingsScreen.discoverabilityEveryone'),
									UsersThreeIcon,
								],
								[
									'contactsOnly',
									t('settingsScreen.discoverabilityContacts'),
									UserCheckIcon,
								],
								['off', t('settingsScreen.discoverabilityOff'), EyeSlashIcon],
							]}
							value={settings.discoverability}
							select={(discoverability) => patch({ discoverability })}
						/>
					</section>
					<div className="flex flex-col gap-3 @min-[17rem]/settings:flex-row">
						{folder && (
							<Tile
								label={folder.label}
								value={
									folder.options.find((option) => option.value === folder.value)
										?.label ?? t('receiveScreen.downloads')
								}
								expanded={panel === 'folder'}
								toggle={() => setPanel(panel === 'folder' ? null : 'folder')}
							>
								<FolderArt />
							</Tile>
						)}
						<Tile
							label={notifications}
							value={t(blocked ? 'settingsScreen.blocked' : levels[level][0])}
							expanded={showNotifications}
							toggle={() =>
								setPanel(showNotifications ? null : 'notifications')
							}
						>
							<BellArt off={blocked || level === 'off'} />
						</Tile>
					</div>
					{folder && panel === 'folder' && <SettingsList rows={[folder]} />}
				</div>
				{showNotifications && (
					<section
						aria-label={t('settingsScreen.notificationSettings')}
						className="min-w-0 rounded-3xl bg-muted/60 pt-3 [&_ul]:bg-transparent @min-[40rem]/settings:col-start-2 @min-[40rem]/settings:row-span-2"
					>
						<NotificationPreview
							level={blocked ? 'off' : level}
							hideNames={settings.notifyPrivate}
						/>
						<SettingsList
							rows={[
								{
									kind: 'toggle',
									icon: EyeSlashIcon,
									label: t('settingsScreen.notifyPrivate'),
									on: settings.notifyPrivate,

									onChange: (on) => patch({ notifyPrivate: on }),
								},
							]}
						/>
						<div className="px-3 pt-1 pb-3">
							<SettingsChoices
								label={notifications}
								options={(['all', 'attention', 'off'] as const).map(
									(id) => [id, t(levels[id][0]), levels[id][2]] as const
								)}
								value={level}
								select={onNotify}
							/>
							<p className="mt-3 text-muted-foreground text-sm">
								{t(
									blocked
										? IS_WEB
											? 'settingsScreen.notificationsBlocked'
											: 'settingsScreen.blockedDevice'
										: levels[level][1]
								)}
							</p>
						</div>
						<SettingsList
							rows={[
								{
									kind: 'toggle',
									label: t('settingsScreen.sounds'),
									icon: SpeakerHighIcon,
									on: settings.sounds,
									onChange: (on) => patch({ sounds: on }),
								},
								...(haptics
									? [
											{
												kind: 'toggle',
												label: t('settingsScreen.haptics'),
												icon: VibrateIcon,
												on: settings.haptics,
												onChange: (on) => patch({ haptics: on }),
											} satisfies Setting,
										]
									: []),
							]}
						/>
					</section>
				)}
				<div
					className={cn(
						'flex min-w-0 flex-col gap-3',
						showNotifications &&
							'@min-[40rem]/settings:col-start-1 @min-[40rem]/settings:row-start-2'
					)}
				>
					{children}
				</div>
			</div>
		</div>
	)
}
