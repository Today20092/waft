import { AnimatePresence, motion } from 'motion/react'
import type { ReactNode } from 'react'
import { fade } from '@/lib/motion'
import { cn } from '@/lib/utils'

/**
 * Words that change in place, such as a status line, a sheet's title or a
 * count. When `on` changes, the new words fade in from just below, where they
 * used to cut. They are still when they first show.
 */
export function Swap({
	on,
	className,
	children,
}: {
	/** What the words stand for: a stage, not a text that ticks. */
	on: string | number | boolean
	className?: string
	children: ReactNode
}) {
	return (
		<AnimatePresence initial={false} mode="popLayout">
			<motion.span
				key={String(on)}
				initial={{ opacity: 0, y: 4 }}
				animate={{ opacity: 1, y: 0 }}
				transition={fade.fast}
				className={cn('block', className)}
			>
				{children}
			</motion.span>
		</AnimatePresence>
	)
}
