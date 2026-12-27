import {
	CheckIcon,
	CircleHalfIcon,
	MoonIcon,
	SunIcon,
} from '@phosphor-icons/react'
import { RadioGroup, RadioPrimitive } from '@/components/ui/radio-group'
import type { Accent, Settings, SettingsPatch, Theme } from '@/core'
import { type MessageKey, t } from '@/i18n'
import { palettes } from '@/lib/accent'
import { SettingsChoices } from './SettingsHighlights'

const modes = {
	system: ['settingsScreen.themeSystem', CircleHalfIcon],
	light: ['settingsScreen.themeLight', SunIcon],
	dark: ['settingsScreen.themeDark', MoonIcon],
} as const
const labels = {
	periwinkle: 'settingsScreen.accentPeriwinkle',
	teal: 'settingsScreen.accentTeal',
	green: 'settingsScreen.accentGreen',
	orange: 'settingsScreen.accentOrange',
	rose: 'settingsScreen.accentRose',
	violet: 'settingsScreen.accentViolet',
} as const satisfies Record<Accent, MessageKey>

type Look = Pick<Settings, 'theme' | 'accent' | 'deviceColors'>

export function paletteLabel(settings: Look, deviceHue: number | null) {
	return t('settingsScreen.appearanceValue', {
		colour: t(
			settings.deviceColors && deviceHue !== null
				? 'settingsScreen.deviceColours'
				: labels[settings.accent]
		),
		brightness: t(modes[settings.theme][0]),
	})
}

/** A sheet, a file and an action drawn with the same tokens as the whole app. */
function PalettePreview({ palette }: { palette: Accent | 'device' }) {
	return (
		<span
			aria-hidden
			data-palette={palette}
			className="flex h-14 w-full items-center justify-center rounded-lg bg-muted px-2 forced-color-adjust-none"
		>
			<span className="flex w-full max-w-20 flex-col gap-1.5 rounded-md bg-card p-1.5">
				<span className="flex items-center gap-1.5">
					<span className="size-2.5 shrink-0 rounded-sm bg-primary" />
					<span className="h-1 w-3/5 rounded-full bg-muted-foreground" />
				</span>
				<span className="h-2 w-full rounded-full bg-primary" />
			</span>
		</span>
	)
}

export function Appearance({
	settings,
	deviceHue,
	patch,
}: {
	settings: Look
	deviceHue: number | null
	patch: (change: SettingsPatch) => void
}) {
	const brightness = [
		'system',
		'light',
		'dark',
	] as const satisfies readonly Theme[]
	return (
		<div className="@container/appearance flex flex-col gap-4 px-4 pt-1 pb-4">
			<div className="flex flex-col gap-2">
				<span className="font-medium text-sm">{t('settingsScreen.theme')}</span>
				<SettingsChoices
					label={t('settingsScreen.theme')}
					options={brightness.map(
						(mode) => [mode, t(modes[mode][0]), modes[mode][1]] as const
					)}
					value={settings.theme}
					select={(theme) => patch({ theme })}
				/>
			</div>
			<div className="flex flex-col gap-2">
				<span className="font-medium text-sm">
					{t('settingsScreen.accent')}
				</span>
				<RadioGroup
					aria-label={t('settingsScreen.accent')}
					value={settings.deviceColors ? 'device' : settings.accent}
					onValueChange={(choice) => {
						if (choice === 'device') patch({ deviceColors: true })
						else {
							const accent = palettes.find((c) => c === choice)
							if (accent) patch({ accent, deviceColors: false })
						}
					}}
					className="grid grid-cols-1 gap-2 @min-[11rem]/appearance:grid-cols-2 @min-[16rem]/appearance:grid-cols-3"
				>
					{palettes.map((accent) => (
						<RadioPrimitive.Root
							key={accent}
							value={accent}
							className="relative flex min-w-0 cursor-pointer flex-col items-center gap-1.5 rounded-xl bg-background p-1.5 pb-2 text-center font-medium text-[0.8125rem] hover:bg-card data-checked:font-semibold data-checked:ring-2 data-checked:ring-primary focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-ring"
						>
							<PalettePreview palette={accent} />
							{t(labels[accent])}
							<RadioPrimitive.Indicator className="absolute top-1 end-1 rounded-full bg-primary p-0.5 text-primary-foreground ring-2 ring-background">
								<CheckIcon aria-hidden weight="bold" className="size-3.5" />
							</RadioPrimitive.Indicator>
						</RadioPrimitive.Root>
					))}
					{(deviceHue !== null || settings.deviceColors) && (
						<RadioPrimitive.Root
							value="device"
							className="col-span-full flex min-h-11 cursor-pointer items-center gap-2 rounded-xl bg-background px-3 py-2 font-medium text-sm hover:bg-card data-checked:ring-2 data-checked:ring-primary focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-ring"
						>
							{deviceHue !== null && (
								<span
									aria-hidden
									data-palette="device"
									className="size-4 shrink-0 rounded-full bg-primary forced-color-adjust-none"
								/>
							)}
							{deviceHue === null
								? t('settingsScreen.deviceFallback', {
										colour: t(labels[settings.accent]),
									})
								: t('settingsScreen.deviceColours')}
							<RadioPrimitive.Indicator className="ms-auto rounded-full bg-primary p-0.5 text-primary-foreground">
								<CheckIcon aria-hidden weight="bold" className="size-3.5" />
							</RadioPrimitive.Indicator>
						</RadioPrimitive.Root>
					)}
				</RadioGroup>
			</div>
		</div>
	)
}
