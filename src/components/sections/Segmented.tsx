import type { Icon } from '@phosphor-icons/react'
import { motion } from 'motion/react'
import { useEffect, useId, useRef } from 'react'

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
	const thumb = useId()
	const buttons = useRef(new Map<T, HTMLButtonElement>())
	useEffect(() => {
		if (focusSelected) buttons.current.get(value)?.focus()
	}, [value, focusSelected])
	return (
		<fieldset className="m-0 grid w-full min-w-0 auto-cols-fr grid-flow-col gap-1 rounded-full border-0 bg-muted p-1">
			{name && <legend className="sr-only">{name}</legend>}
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
						className="relative isolate flex min-h-9 items-center justify-center gap-1.5 rounded-full px-3 text-muted-foreground text-sm transition-colors focus-visible:outline-2 focus-visible:outline-ring aria-pressed:font-medium aria-pressed:text-foreground"
					>
						{value === o && (
							<motion.span
								aria-hidden
								layoutId={thumb}
								className="absolute inset-0 -z-10 rounded-full bg-background shadow-sm"
							/>
						)}
						{OptionIcon && <OptionIcon className="size-4" />}
						{label(o)}
					</button>
				)
			})}
		</fieldset>
	)
}
