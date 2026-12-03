import { motion } from 'motion/react'
import type { ReactNode } from 'react'
import { TextShimmer } from '@/components/motion/text-shimmer'

/** Something is pending on someone else: say who, what they must do, and for how long. */
export function Waiting({
	title,
	children,
}: {
	title: string
	children?: ReactNode
}) {
	return (
		<section
			role="status"
			className="flex flex-col items-center gap-1.5 py-4 text-center"
		>
			{/* Rings ripple out from a dot, like a call going out: still trying, nothing stuck. */}
			<span
				aria-hidden
				className="relative mb-3 grid size-10 place-items-center"
			>
				{[0, 1].map((i) => (
					<motion.span
						key={i}
						className="absolute inset-0 rounded-full bg-primary/25"
						initial={{ scale: 0.3, opacity: 0.8 }}
						animate={{ scale: 1.4, opacity: 0 }}
						transition={{
							duration: 2,
							delay: i,
							repeat: Number.POSITIVE_INFINITY,
							ease: 'easeOut',
						}}
					/>
				))}
				<span className="size-3 rounded-full bg-primary" />
			</span>
			<TextShimmer className="font-medium text-sm">{title}</TextShimmer>
			{children && (
				<div className="max-w-xs text-muted-foreground text-sm">{children}</div>
			)}
		</section>
	)
}
