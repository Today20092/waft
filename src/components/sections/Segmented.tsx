import type { Icon } from '@phosphor-icons/react'
import { motion } from 'motion/react'
import { useEffect, useRef } from 'react'

/**
 * A pill switch between a few options; the thumb slides to the picked one.
 * Buttons with `aria-pressed` in a fieldset, so a screen reader hears what
 * the group chooses and which option is on.
 */
export function Segmented<T extends string>({
	value,
	options,
	label,
	icon,
	name,
	focusSelected,
	onChange,
}: {
	value: T
	options: readonly T[]
	label: (v: T) => string
	icon?: (v: T) => Icon
	/** What the group chooses, for screen readers. */
	name?: string
	/** The option was chosen from a button that is gone now: put focus on it. */
	focusSelected?: boolean
	onChange: (v: T) => void
}) {
	const buttons = useRef(new Map<T, HTMLButtonElement>())
	useEffect(() => {
		if (focusSelected) buttons.current.get(value)?.focus()
	}, [value, focusSelected])
	return (
		<fieldset className="relative isolate m-0 grid w-full min-w-0 auto-cols-[minmax(0,1fr)] grid-flow-col rounded-full border-0 bg-muted p-1">
			{name && <legend className="sr-only">{name}</legend>}
			{/* One thumb that moves sideways in the track. A layoutId moves it between screen
			    positions instead, so it flew in from afar when a sheet changed height. */}
			<motion.span
				aria-hidden
				initial={false}
				animate={{ x: `${options.indexOf(value) * 100}%` }}
				style={{ width: `calc((100% - 0.5rem) / ${options.length})` }}
				className="absolute inset-y-1 left-1 -z-10 rounded-full bg-background shadow-sm"
			/>
			{options.map((o) => {
				const OptionIcon = icon?.(o)
				return (
					<button
						key={o}
						ref={(el) => {
							if (el) buttons.current.set(o, el)
						}}
						type="button"
						aria-pressed={value === o}
						onClick={() => onChange(o)}
						className="flex min-h-9 items-center justify-center gap-1.5 rounded-full px-3 text-muted-foreground text-sm transition-colors focus-visible:outline-2 focus-visible:outline-ring aria-pressed:font-medium aria-pressed:text-foreground"
					>
						{OptionIcon && <OptionIcon className="size-4" />}
						{label(o)}
					</button>
				)
			})}
		</fieldset>
	)
}
