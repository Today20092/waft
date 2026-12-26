import {
	CaretDownIcon,
	CheckIcon,
	PencilSimpleIcon,
} from '@phosphor-icons/react'
import { useId, useRef, useState } from 'react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useTranslation } from '@/i18n'

function focusValue(form: HTMLFormElement | null) {
	const input = form?.querySelector('input')
	input?.focus()
	input?.select()
}

function LimitArt({ days }: { days?: number }) {
	return (
		<svg className="h-10 w-14" viewBox="0 0 80 60" aria-hidden="true">
			{days ? (
				<g transform="rotate(7 40 30)">
					<rect
						x="12"
						y="10"
						width="56"
						height="47"
						rx="9"
						fill="var(--warning)"
					/>
					<rect
						x="12"
						y="7"
						width="56"
						height="47"
						rx="8"
						fill="var(--brand-paper)"
					/>
					<path
						d="M12 23V15Q12 7 21 7H59Q68 7 68 15V23Z"
						fill="var(--warning)"
					/>
					<path
						d="M26 4V13M54 4V13"
						stroke="var(--brand-ink)"
						strokeWidth="5"
						strokeLinecap="round"
					/>
					<text
						x="40"
						y="47"
						textAnchor="middle"
						fill="var(--brand-ink)"
						style={{ fontSize: 24, fontWeight: 800 }}
					>
						{days}
					</text>
				</g>
			) : (
				<g transform="rotate(-8 40 30)">
					<path
						d="M7 35L15 12Q17 6 23 6H57Q63 6 65 12L73 35Z"
						fill="color-mix(in oklab,var(--brand-periwinkle) 50%,var(--brand-paper))"
					/>
					<path d="M18 26L22 14H57L62 26Z" fill="var(--brand-periwinkle)" />
					<rect
						x="6"
						y="29"
						width="68"
						height="23"
						rx="8"
						fill="var(--brand-periwinkle)"
					/>
					<rect
						x="10"
						y="32"
						width="60"
						height="15"
						rx="5"
						fill="var(--brand-ink)"
					/>
					<path
						d="M18 39.5H37"
						stroke="var(--brand-paper)"
						strokeWidth="3"
						strokeLinecap="round"
					/>
					<circle cx="60" cy="39.5" r="3.6" fill="var(--brand-mint)" />
				</g>
			)}
		</svg>
	)
}

type Field = 'limit' | 'days'

export function HoldingLimits({
	limit,
	days,
	max,
	hint,
	onLimit,
	onDays,
}: {
	limit: number
	days: number
	max: number
	hint: string
	onLimit: (value: number) => void
	onDays: (value: number) => void
}) {
	const { t } = useTranslation()
	const id = useId()
	const [open, setOpen] = useState<Field>()
	const [custom, setCustom] = useState(false)
	const trigger = useRef<HTMLButtonElement | null>(null)
	const fields = {
		limit: {
			label: t('holding.limit'),
			value: limit,
			max,
			hint,
			presets: [5, 10, 25, 50],
			save: onLimit,
			format: (n: number) => `${n} GB`,
		},
		days: {
			label: t('holding.keepFor'),
			value: days,
			max: 30,
			hint: t('holding.keepForHint'),
			presets: [1, 7, 14, 30],
			save: onDays,
			format: (count: number) => t('holding.duration', { count }),
		},
	}
	const active = open && fields[open]
	const close = () => {
		setOpen(undefined)
		trigger.current?.focus()
	}
	function commit(n: number) {
		if (!active || !Number.isInteger(n) || n < 1 || n > active.max) return
		if (n !== active.value) active.save(n)
		close()
	}
	return (
		<fieldset
			className="min-w-0"
			onKeyDown={(e) => {
				if (e.key === 'Escape' && open) {
					e.stopPropagation()
					close()
				}
			}}
		>
			<div className="grid grid-cols-2 gap-2.5">
				{(['limit', 'days'] as const).map((key) => {
					const field = fields[key]
					return (
						<button
							type="button"
							key={key}
							aria-expanded={open === key}
							aria-controls={id}
							className="relative grid gap-1 rounded-2xl bg-background p-3 text-start hover:bg-primary/10 focus-visible:outline-2 focus-visible:outline-ring aria-expanded:ring-2 aria-expanded:ring-primary"
							onClick={(e) => {
								trigger.current = e.currentTarget
								setCustom(false)
								setOpen(open === key ? undefined : key)
							}}
						>
							<LimitArt days={key === 'days' ? days : undefined} />
							<span className="text-muted-foreground text-xs font-medium">
								{field.label}
							</span>
							<strong className="text-lg leading-tight tracking-tight tabular-nums">
								{field.format(field.value)}
							</strong>
							<CaretDownIcon
								aria-hidden
								className="absolute end-3 top-3 size-4 text-muted-foreground in-aria-expanded:rotate-180"
							/>
						</button>
					)
				})}
			</div>
			<div id={id}>
				{active && (
					<div key={open} className="pt-3">
						{custom ? (
							<form
								ref={focusValue}
								className="flex flex-wrap items-center gap-2"
								onSubmit={(e) => {
									e.preventDefault()
									commit(Number(new FormData(e.currentTarget).get('value')))
								}}
							>
								<Input
									nativeInput
									type="number"
									name="value"
									inputMode="numeric"
									min={1}
									max={active.max}
									step={1}
									required
									defaultValue={active.value}
									aria-label={active.label}
									aria-describedby={`${id}-hint`}
									className="w-20"
								/>
								<span className="text-sm">
									{open === 'limit' ? 'GB' : t('holding.days')}
								</span>
								<Button className="min-h-11" type="submit">
									{t('holding.apply')}
								</Button>
								<Button className="min-h-11" variant="ghost" onClick={close}>
									{t('cancel')}
								</Button>
							</form>
						) : (
							<div className="flex flex-wrap gap-1.5">
								{active.presets
									.filter((n) => n <= active.max)
									.map((n) => (
										<Button
											key={n}
											className="min-h-11 grow rounded-xl"
											variant={n === active.value ? 'default' : 'outline'}
											aria-pressed={n === active.value}
											onClick={() => commit(n)}
										>
											{n === active.value && <CheckIcon />}
											{active.format(n)}
										</Button>
									))}
								<Button
									className="min-h-11 grow rounded-xl"
									variant="outline"
									onClick={() => setCustom(true)}
								>
									<PencilSimpleIcon />
									{t('holding.custom')}
								</Button>
							</div>
						)}
						<p className="mt-2 text-xs text-muted-foreground" id={`${id}-hint`}>
							{active.hint}
						</p>
					</div>
				)}
			</div>
		</fieldset>
	)
}
