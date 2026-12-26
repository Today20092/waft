import { CaretRightIcon, type Icon } from '@phosphor-icons/react'
import { useId } from 'react'
import { Radio, RadioGroup } from '@/components/ui/radio-group'
import { Switch } from '@/components/ui/switch'
import { cn } from '@/lib/utils'

export type Setting =
	| {
			kind: 'toggle'
			icon?: Icon
			label: string
			description?: string
			on: boolean
			disabled?: boolean
			onChange?: (on: boolean) => void
	  }
	| {
			kind: 'value'
			label: string
			description?: string
			value: string
			/** Loses something: its label says so in red. */
			destructive?: boolean
			onClick?: () => void
	  }
	| {
			kind: 'choice'
			label: string
			description?: string
			value: string
			options: { value: string; label: string }[]
			onChange: (value: string) => void
	  }

/** Grouped settings rows: toggles and choices act immediately; values open a picker. */
export function SettingsList({
	label,
	rows,
}: {
	label?: string
	rows: Setting[]
}) {
	return (
		<section className="flex flex-col gap-2">
			{label && (
				<h2 className="font-medium text-muted-foreground text-xs uppercase tracking-wide">
					{label}
				</h2>
			)}
			<ul className="divide-y divide-border/60 rounded-3xl bg-muted/60">
				{rows.map((r) => (
					<li key={r.label}>
						{r.kind === 'choice' ? (
							<ChoiceRow row={r} />
						) : (
							<Row onClick={r.kind === 'value' ? r.onClick : undefined}>
								{r.kind === 'toggle' && r.icon && (
									<r.icon
										aria-hidden
										weight="duotone"
										className="hidden size-6 shrink-0 text-primary @min-[16rem]/settings:block"
									/>
								)}
								<span className="min-w-0 flex-1">
									<span
										className={cn(
											'block font-medium text-sm',
											r.kind === 'value' &&
												r.destructive &&
												'text-destructive-foreground'
										)}
									>
										{r.label}
									</span>
									{r.description && (
										<span className="block text-muted-foreground text-xs">
											{r.description}
										</span>
									)}
								</span>
								{r.kind === 'toggle' ? (
									r.onChange ? (
										<Switch
											checked={r.on}
											disabled={r.disabled}
											onCheckedChange={r.onChange}
											aria-label={r.label}
										/>
									) : (
										<Switch
											defaultChecked={r.on}
											disabled={r.disabled}
											aria-label={r.label}
										/>
									)
								) : (
									// A long folder name or path wraps instead of leaving the row.
									<span className="flex max-w-3/5 items-center gap-1 text-muted-foreground text-sm">
										<span className="wrap-anywhere min-w-0">{r.value}</span>
										<CaretRightIcon aria-hidden className="size-4 shrink-0" />
									</span>
								)}
							</Row>
						)}
					</li>
				))}
			</ul>
		</section>
	)
}

/** A value row with an action is one button; anything else is a plain row. */
function Row({
	onClick,
	children,
}: {
	onClick?: () => void
	children: React.ReactNode
}) {
	const className = 'flex w-full items-center gap-3 px-4 py-3.5 text-left'
	return onClick ? (
		<button
			type="button"
			onClick={onClick}
			className={`${className} rounded-3xl focus-visible:outline-2 focus-visible:outline-ring`}
		>
			{children}
		</button>
	) : (
		<div className={className}>{children}</div>
	)
}

/** A setting with a few named options, all shown, picked with one tap. */
function ChoiceRow({ row }: { row: Extract<Setting, { kind: 'choice' }> }) {
	const id = useId()
	return (
		<div className="flex flex-col gap-3 px-4 py-3.5">
			<span>
				<span id={`${id}-label`} className="block font-medium text-sm">
					{row.label}
				</span>
				{row.description && (
					<span
						id={`${id}-hint`}
						className="block text-muted-foreground text-xs"
					>
						{row.description}
					</span>
				)}
			</span>
			<RadioGroup
				value={row.value}
				onValueChange={(value) => row.onChange(value as string)}
				aria-labelledby={`${id}-label`}
				aria-describedby={row.description ? `${id}-hint` : undefined}
				className="flex flex-wrap gap-2"
			>
				{row.options.map((option) => (
					// biome-ignore lint/a11y/noLabelWithoutControl: Radio renders the control inside
					<label
						key={option.value}
						className="flex min-h-11 cursor-pointer items-center gap-2 rounded-full bg-background px-4 text-sm has-data-checked:font-medium has-data-checked:ring-2 has-data-checked:ring-primary has-focus-visible:outline-2 has-focus-visible:outline-ring"
					>
						<Radio value={option.value} />
						{option.label}
					</label>
				))}
			</RadioGroup>
		</div>
	)
}
