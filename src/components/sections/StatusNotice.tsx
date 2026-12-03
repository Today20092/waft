import {
	CheckCircleIcon,
	InfoIcon,
	WarningCircleIcon,
	WarningIcon,
} from '@phosphor-icons/react'
import { motion } from 'motion/react'
import type { ReactNode } from 'react'
import {
	Alert,
	AlertAction,
	AlertDescription,
	AlertTitle,
} from '@/components/ui/alert'
import { spring } from '@/lib/motion'

const icons = {
	info: InfoIcon,
	success: CheckCircleIcon,
	warning: WarningIcon,
	error: WarningCircleIcon,
}

/** Outcome or problem, said where the person is looking, with what happens next. */
export function StatusNotice({
	tone,
	title,
	children,
	action,
}: {
	tone: keyof typeof icons
	title: string
	children?: ReactNode
	action?: ReactNode
}) {
	const Icon = icons[tone]
	return (
		// Rises in with a little give, so a new outcome catches the eye without a jolt.
		<motion.div
			initial={{ opacity: 0, y: 8, scale: 0.97 }}
			animate={{ opacity: 1, y: 0, scale: 1 }}
			transition={spring.bouncy}
		>
			<Alert variant={tone} className="rounded-3xl border-0">
				<Icon weight="fill" />
				<AlertTitle>{title}</AlertTitle>
				{children && <AlertDescription>{children}</AlertDescription>}
				{action && <AlertAction>{action}</AlertAction>}
			</Alert>
		</motion.div>
	)
}
