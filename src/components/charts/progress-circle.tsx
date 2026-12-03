'use client'

import { motion } from 'motion/react'
import type * as React from 'react'
import { spring } from '@/lib/motion'
import { cn } from '@/lib/utils'

export type ProgressCircleProps = {
	value: number
	max?: number
	/** Diameter in px. */
	size?: number
	strokeWidth?: number
	/** CSS colour of the progress arc. */
	color?: string
	/** Centre content, e.g. "72%". */
	children?: React.ReactNode
	className?: string
	'aria-label'?: string
}

export function ProgressCircle({
	value,
	max = 100,
	size = 64,
	strokeWidth = 6,
	color = 'var(--chart-1)',
	children,
	className,
	'aria-label': ariaLabel,
}: ProgressCircleProps) {
	const clamped = Math.min(Math.max(value, 0), max)
	const radius = (size - strokeWidth) / 2
	const circumference = 2 * Math.PI * radius
	const offset = circumference * (1 - (max > 0 ? clamped / max : 0))

	return (
		<div
			aria-label={ariaLabel}
			aria-valuemax={max}
			aria-valuemin={0}
			aria-valuenow={clamped}
			className={cn(
				'relative inline-flex shrink-0 items-center justify-center',
				className
			)}
			data-slot="progress-circle"
			role="progressbar"
			style={{ height: size, width: size }}
		>
			<svg
				aria-hidden="true"
				className="-rotate-90"
				height={size}
				viewBox={`0 0 ${size} ${size}`}
				width={size}
			>
				<circle
					className="stroke-muted"
					cx={size / 2}
					cy={size / 2}
					fill="none"
					r={radius}
					strokeWidth={strokeWidth}
				/>
				{/* A spring keeps its velocity when progress updates arrive mid-move; a CSS transition would restart each time. */}
				<motion.circle
					initial={false}
					animate={{ strokeDashoffset: offset }}
					transition={spring.smooth}
					cx={size / 2}
					cy={size / 2}
					fill="none"
					r={radius}
					stroke={color}
					strokeDasharray={circumference}
					strokeLinecap="round"
					strokeWidth={strokeWidth}
				/>
			</svg>
			{children ? (
				<div className="absolute inset-0 flex items-center justify-center font-medium text-sm tabular-nums">
					{children}
				</div>
			) : null}
		</div>
	)
}
