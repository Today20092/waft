import { BellRingingIcon, LockKeyIcon } from '@phosphor-icons/react'
import { useId } from 'react'
import { useTranslation } from '@/i18n'

function Landscape() {
	const id = useId()
	return (
		<svg
			viewBox="0 0 320 222"
			className="absolute inset-0 -z-10 size-full forced-colors:hidden"
			aria-hidden="true"
			preserveAspectRatio="xMidYMid slice"
		>
			<defs>
				<linearGradient id={`${id}-dusk`} x2="0" y2="1">
					<stop stopColor="var(--lock-zenith)" />
					<stop offset=".44" stopColor="var(--lock-dusk)" />
					<stop offset=".7" stopColor="var(--lock-sunset)" />
					<stop offset="1" stopColor="var(--lock-horizon)" />
				</linearGradient>
				<linearGradient id={`${id}-range`} x2=".25" y2="1">
					<stop stopColor="var(--lock-ridge)" />
					<stop offset="1" stopColor="var(--lock-shade)" />
				</linearGradient>
			</defs>
			<path fill={`url(#${id}-dusk)`} d="M0 0H320V222H0z" />
			<g fill="var(--lock-moon)">
				<path d="M253 27a15 15 0 1 0 18 19 16 16 0 0 1-18-19" />
				<circle cx="83" cy="44" r="1.25" />
				<circle cx="213" cy="24" r="1.2" />
				<circle cx="235" cy="69" r=".8" />
				<circle cx="302" cy="24" r=".9" />
				<circle cx="96" cy="69" r="1" />
				<circle cx="37" cy="23" r=".9" />
				<path d="M63 28l1 4 4 1-4 1-1 4-1-4-4-1 4-1zm223 30 1 3 3 1-3 1-1 3-1-3-3-1 3-1z" />
			</g>
			<path
				fill="var(--lock-cloud)"
				opacity=".36"
				d="M0 70Q66 54 127 78Q63 66 0 87ZM320 91Q280 82 196 102L320 97Z"
			/>
			<path
				fill="var(--lock-peak)"
				d="M0 92 44 105 74 103 103 117 149 98 165 102 199 80 216 87 236 74 274 99 320 80V222H0Z"
			/>
			<path
				fill="var(--lock-snow)"
				d="m174 96 25-16 17 7 20-13 26 17-21-7-6-4-12 12-21-5-6 4-3-3z"
			/>
			<path
				fill={`url(#${id}-range)`}
				d="M0 69Q34 82 55 107T140 142L199 132Q242 127 273 90L320 63V222H0Z"
			/>
			<path
				fill="var(--lock-forest)"
				d="M0 117Q66 148 83 173T193 185Q240 181 320 102V222H0Z"
			/>
			<path fill="var(--lock-valley)" d="M0 158Q137 247 320 147V222H0Z" />
		</svg>
	)
}

export function NotificationPreview({
	level,
	hideNames,
}: {
	level: 'all' | 'attention' | 'off'
	hideNames: boolean
}) {
	const { t } = useTranslation()
	const who = hideNames ? t('notify.private.contact.inside') : 'Sara'
	const failed = level === 'attention'
	const title = failed
		? t('notify.transferFailed.to', { who })
		: t('notify.received.titleFrom', {
				who,
				what: t('notify.kind.photo', { count: 1 }),
			})
	const detail = failed
		? t(hideNames ? 'notify.private.failed' : 'error.busy')
		: hideNames
			? '3.2 MB'
			: 'Beach.jpg · 3.2 MB'

	return (
		<>
			<h3 className="mx-4 mt-0.5 mb-3.5 flex items-center gap-2 text-base leading-[1.35] font-[750] tracking-[-0.015em] min-[665px]:mb-4.5 min-[665px]:text-[1.18rem]">
				<BellRingingIcon
					aria-hidden="true"
					className="size-5.5 shrink-0 text-warning-foreground"
				/>
				{t('settingsScreen.lockPreview')}
			</h3>
			<div className="relative isolate mx-3 overflow-hidden rounded-xl bg-(--lock-zenith) px-2.5 py-3.5 text-(--brand-paper) min-[665px]:pt-7 min-[665px]:pb-5">
				<Landscape />
				<div
					aria-hidden="true"
					data-off={level === 'off'}
					className="data-[off=true]:mt-3 [text-shadow:0_1px_6px_color-mix(in_srgb,var(--brand-ink)_31%,transparent)] mb-3.5 grid justify-items-center gap-0.5 text-[2.5rem] leading-[1.14] font-semibold tracking-[-0.045em] tabular-nums min-[665px]:mb-6.5"
				>
					<LockKeyIcon className="size-4" />
					9:41
				</div>
				<div role="status">
					{level === 'off' ? (
						<div className="min-h-22">
							<span className="sr-only">
								{t('settingsScreen.notifyOffHint')}
							</span>
						</div>
					) : (
						<div className="grid min-h-25 content-center gap-[3px] rounded-xl bg-(--lock-notice) px-3.5 py-3 text-(--lock-detail) leading-[1.35] font-medium wrap-anywhere">
							<span className="mb-0.5 flex items-center gap-1.5 text-[0.76rem] font-[650]">
								<img
									alt=""
									className="size-4.5"
									src={`${import.meta.env.BASE_URL}favicon.svg`}
								/>
								Waft
								<span className="ml-auto">
									{t('settingsScreen.previewNow')}
								</span>
							</span>
							<b className="text-[0.9rem] leading-[1.36] font-bold text-(--brand-paper)">
								{title}
							</b>
							<span className="text-[0.82rem]">{detail}</span>
						</div>
					)}
				</div>
			</div>
		</>
	)
}
